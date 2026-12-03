/* O que depende dos cabeçalhos do FFmpeg fica aqui; o Rust (src/decode.rs) só vê estas funções. */
#define COBJMACROS
#include <stdio.h>
#include <string.h>
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>

typedef struct {
    AVCodecContext *ctx;
    AVFrame *frame;
    AVPacket *packet;
    uint8_t *nv12;
    int nv12_size;
} Dec;

/* Espelho de RawPicture em src/decode.rs. */
typedef struct {
    int32_t gpu;
    void *texture;
    uint32_t index;
    const uint8_t *nv12;
    uint32_t width;
    uint32_t height;
} DecPicture;

static enum AVPixelFormat pick_format(AVCodecContext *ctx, const enum AVPixelFormat *formats) {
    for (const enum AVPixelFormat *f = formats; *f != AV_PIX_FMT_NONE; f++)
        if (*f == AV_PIX_FMT_D3D11)
            return *f;
    return avcodec_default_get_format(ctx, formats);
}

/* Liga o decodificador ao dispositivo D3D11 de quem desenha. Falhar aqui só significa decodificar no processador. */
static void use_device(AVCodecContext *ctx, void *device) {
    AVBufferRef *ref = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA);
    if (!ref)
        return;
    AVD3D11VADeviceContext *d3d11 = ((AVHWDeviceContext *)ref->data)->hwctx;
    d3d11->device = (ID3D11Device *)device;
    ID3D11Device_AddRef(d3d11->device); /* o FFmpeg solta quando o contexto morre */
    if (av_hwdevice_ctx_init(ref) < 0) {
        av_buffer_unref(&ref);
        return;
    }
    ctx->hw_device_ctx = ref;
    ctx->get_format = pick_format;
}

void dec_free(Dec *d) {
    if (!d)
        return;
    avcodec_free_context(&d->ctx);
    av_frame_free(&d->frame);
    av_packet_free(&d->packet);
    av_free(d->nv12);
    av_free(d);
}

Dec *dec_new(int hevc, void *device) {
    const AVCodec *codec = avcodec_find_decoder(hevc ? AV_CODEC_ID_HEVC : AV_CODEC_ID_H264);
    Dec *d = codec ? av_mallocz(sizeof(Dec)) : NULL;
    if (!d)
        return NULL;
    av_log_set_level(AV_LOG_QUIET); /* quadro estragado é normal ao vivo */
    d->ctx = avcodec_alloc_context3(codec);
    d->frame = av_frame_alloc();
    d->packet = av_packet_alloc();
    if (!d->ctx || !d->frame || !d->packet) {
        dec_free(d);
        return NULL;
    }
    /* ao vivo: sem segurar quadros para paralelizar */
    d->ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    d->ctx->thread_type = FF_THREAD_SLICE;
    d->ctx->extra_hw_frames = 2;
    if (device)
        use_device(d->ctx, device);
    if (avcodec_open2(d->ctx, codec, NULL) < 0) {
        dec_free(d);
        return NULL;
    }
    return d;
}

/* size 0 = esvaziar. Devolve 0 ou um código negativo do FFmpeg. */
int dec_send(Dec *d, const uint8_t *data, int size) {
    if (size == 0)
        return avcodec_send_packet(d->ctx, NULL);
    int code = av_new_packet(d->packet, size); /* já com a folga que o decodificador exige */
    if (code < 0)
        return code;
    memcpy(d->packet->data, data, size);
    code = avcodec_send_packet(d->ctx, d->packet);
    av_packet_unref(d->packet);
    return code;
}

/* YUV 4:2:0 em três planos -> NV12 (Y, depois U e V alternados). */
static int to_nv12(Dec *d, DecPicture *out) {
    const AVFrame *f = d->frame;
    if (f->format != AV_PIX_FMT_YUV420P && f->format != AV_PIX_FMT_YUVJ420P)
        return AVERROR_PATCHWELCOME;
    int w = f->width & ~1, h = f->height & ~1;
    int size = w * h * 3 / 2;
    if (size > d->nv12_size) {
        av_free(d->nv12);
        d->nv12 = av_malloc(size);
        d->nv12_size = d->nv12 ? size : 0;
        if (!d->nv12)
            return AVERROR(ENOMEM);
    }
    uint8_t *to = d->nv12;
    for (int y = 0; y < h; y++, to += w)
        memcpy(to, f->data[0] + (ptrdiff_t)y * f->linesize[0], w);
    for (int y = 0; y < h / 2; y++, to += w) {
        const uint8_t *u = f->data[1] + (ptrdiff_t)y * f->linesize[1];
        const uint8_t *v = f->data[2] + (ptrdiff_t)y * f->linesize[2];
        for (int x = 0; x < w / 2; x++) {
            to[2 * x] = u[x];
            to[2 * x + 1] = v[x];
        }
    }
    out->nv12 = d->nv12;
    out->width = w;
    out->height = h;
    return 0;
}

/* 1 = saiu um quadro (vale até a próxima chamada), 0 = precisa de mais dados, negativo = erro. */
int dec_receive(Dec *d, DecPicture *out) {
    av_frame_unref(d->frame);
    int code = avcodec_receive_frame(d->ctx, d->frame);
    if (code == AVERROR_EOF) {
        avcodec_flush_buffers(d->ctx); /* depois de esvaziar, volta a aceitar dados */
        return 0;
    }
    if (code == AVERROR(EAGAIN))
        return 0;
    if (code < 0)
        return code;
    memset(out, 0, sizeof(*out));
    if (d->frame->format == AV_PIX_FMT_D3D11) {
        out->gpu = 1;
        out->texture = d->frame->data[0];
        out->index = (uint32_t)(intptr_t)d->frame->data[1];
        out->width = d->frame->width;
        out->height = d->frame->height;
        return 1;
    }
    code = to_nv12(d, out);
    return code < 0 ? code : 1;
}
