//! Ligação com dhnetsdk.dll e dhplay.dll, carregadas do SIM Next instalado.
//! Assinaturas e deslocamentos lidos do wrapper NetSDKCS.dll.

use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library};
use std::ffi::c_void;
use std::path::Path;

pub const SDK_DIR: &str = r"C:\Program Files\Intelbras\SIMNext\SIM Next";

pub const REALPLAY_MAIN: i32 = 2;
pub const REALPLAY_SUB: i32 = 3;
pub const REALDATA_RAW: u32 = 1;
pub const DECODE_SW: i32 = 1;
pub const DECODE_HW_D3D11: i32 = 5;
pub const RENDER_NOTSET: i32 = 0;
pub const RENDER_D3D11: i32 = 5;

#[repr(C)]
pub struct DeviceInfo {
    pub serial: [u8; 48],
    pub alarm_in: i32,
    pub alarm_out: i32,
    pub disks: i32,
    pub dvr_type: i32,
    pub chan_num: i32,
    pub limit_login_time: u8,
    pub left_log_times: u8,
    pub reserved1: [u8; 2],
    pub lock_left_time: i32,
    pub reserved2: [u8; 24],
}

#[repr(C)]
pub struct LoginIn {
    pub size: u32,
    pub ip: [u8; 64],
    pub port: i32,
    pub user: [u8; 64],
    pub password: [u8; 64],
    pub spec_cap: i32,
    pub reserved: [u8; 4],
    pub cap_param: *const c_void,
}

#[repr(C)]
pub struct LoginOut {
    pub size: u32,
    pub device: DeviceInfo,
    pub error: i32,
    pub reserved: [u8; 132],
}

pub type ConnectionCb = unsafe extern "system" fn(isize, *const u8, i32, usize);
pub type DataCb = unsafe extern "system" fn(isize, u32, *mut u8, u32, isize, usize);

macro_rules! api {
    ($($lib:ident { $($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)* })*) => {
        #[allow(non_snake_case)]
        pub struct Api {
            $($(pub $name: unsafe extern "system" fn($($arg),*) $(-> $ret)?,)*)*
            // mantém as DLLs carregadas enquanto os ponteiros existirem
            _libs: Vec<Library>,
        }

        impl Api {
            #[allow(non_snake_case)]
            pub fn load(dir: &Path) -> Result<Api, String> {
                let mut libs = Vec::new();
                $(
                    let file = dir.join(concat!(stringify!($lib), ".dll"));
                    // dependências (Infra.dll etc.) vêm da mesma pasta
                    let lib = unsafe { Library::load_with_flags(&file, LOAD_WITH_ALTERED_SEARCH_PATH) }
                        .map_err(|e| format!("não foi possível carregar {}: {e}", file.display()))?;
                    $(
                        let $name = *unsafe {
                            lib.get::<unsafe extern "system" fn($($arg),*) $(-> $ret)?>(stringify!($name).as_bytes())
                        }
                        .map_err(|e| format!("função {} ausente: {e}", stringify!($name)))?;
                    )*
                    libs.push(lib);
                )*
                Ok(Api { $($($name,)*)* _libs: libs })
            }
        }
    };
}

api! {
    dhnetsdk {
        CLIENT_InitEx: fn(ConnectionCb, usize, *const c_void) -> i32;
        CLIENT_Cleanup: fn();
        CLIENT_GetLastError: fn() -> u32;
        CLIENT_LoginWithHighLevelSecurity: fn(*const LoginIn, *mut LoginOut) -> isize;
        CLIENT_Logout: fn(isize) -> i32;
        CLIENT_QueryChannelName: fn(isize, *mut u8, i32, *mut i32, i32) -> i32;
        CLIENT_GetNewDevConfig: fn(isize, *const u8, i32, *mut u8, u32, *mut i32, i32) -> i32;
        CLIENT_RealPlayEx: fn(isize, i32, isize, i32) -> isize;
        CLIENT_StopRealPlayEx: fn(isize) -> i32;
        CLIENT_SetRealDataCallBackEx2: fn(isize, DataCb, usize, u32) -> i32;
    }
    dhplay {
        PLAY_GetFreePort: fn(*mut i32) -> i32;
        PLAY_ReleasePort: fn(i32) -> i32;
        PLAY_SetStreamOpenMode: fn(i32, u32) -> i32;
        PLAY_OpenStream: fn(i32, *const u8, u32, u32) -> i32;
        PLAY_CloseStream: fn(i32) -> i32;
        PLAY_SetEngine: fn(i32, i32, i32) -> i32;
        PLAY_Play: fn(i32, isize) -> i32;
        PLAY_Stop: fn(i32) -> i32;
        PLAY_InputData: fn(i32, *const u8, u32) -> i32;
        PLAY_GetLastError: fn(i32) -> u32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};
    use std::path::Path;

    #[test]
    fn struct_layout_matches_sdk() {
        assert_eq!(size_of::<DeviceInfo>(), 100);
        assert_eq!(size_of::<LoginIn>(), 216);
        assert_eq!(size_of::<LoginOut>(), 240);
        assert_eq!(offset_of!(DeviceInfo, chan_num), 64);
        assert_eq!(offset_of!(LoginIn, password), 136);
        assert_eq!(offset_of!(LoginOut, error), 104);
    }

    #[test]
    fn loads_every_function_from_installed_sdk() {
        Api::load(Path::new(SDK_DIR)).expect("SDK instalado");
    }
}
