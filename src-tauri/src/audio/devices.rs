use anyhow::{anyhow, Context, Result};
use std::thread;
use windows::{
    core::{Error as WindowsError, GUID, HRESULT, PCWSTR},
    Win32::{
        Media::Audio::{
            eConsole, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
            DEVICE_STATE_ACTIVE,
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
            StructuredStorage::PropVariantToStringAlloc, CLSCTX_ALL, COINIT_MULTITHREADED,
            STGM_READ,
        },
        UI::Shell::PropertiesSystem::PROPERTYKEY,
    },
};

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

pub(crate) struct ComApartment;
impl ComApartment {
    fn init() -> Result<Self> {
        // CoInitializeEx is called only by native threads created for audio work.  In
        // particular, never call this on a Tauri UI or async-runtime worker thread: one
        // of those may already be initialized as STA, which returns RPC_E_CHANGED_MODE.
        let hresult = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let detail = format_hresult(hresult);
        if hresult.is_ok() {
            tracing::info!(hresult = %detail, "COM initialization result");
            // S_OK and S_FALSE both increment COM's per-thread initialization count and
            // therefore both require one matching CoUninitialize in Drop.
            Ok(Self)
        } else {
            if hresult.0 as u32 == 0x8001_0106 {
                tracing::error!(hresult = %detail, "COM initialization returned RPC_E_CHANGED_MODE; audio work must run on its dedicated MTA thread");
            } else {
                tracing::error!(hresult = %detail, "COM initialization failed");
            }
            Err(anyhow!("COM initialization failed: {detail}"))
        }
    }
}
impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub fn output_devices() -> Result<Vec<AudioDevice>> {
    let thread = thread::Builder::new()
        .name("audio-device-enumeration".into())
        .spawn(|| {
            tracing::info!("audio-device enumeration thread started");
            output_devices_on_com_thread()
        })
        .context("Could not start the audio-device enumeration thread")?;
    thread
        .join()
        .map_err(|_| anyhow!("Audio-device enumeration thread panicked"))?
}

/// Enumerates only serializable Rust data, so no COM interface can escape its MTA thread.
fn output_devices_on_com_thread() -> Result<Vec<AudioDevice>> {
    let _com = ComApartment::init()?;
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .context("Could not create Windows audio device enumerator")?;
        let default = match enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
            Ok(device) => Some((device_id(&device)?, device_name(&device)?)),
            Err(error) => {
                tracing::error!(
                    hresult = %format_windows_error(&error),
                    "Could not identify the default Windows output device"
                );
                None
            }
        };
        let collection = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .context("Could not enumerate active Windows output devices")?;
        let count = collection.GetCount()?;
        let mut devices = Vec::with_capacity(count as usize);
        for index in 0..count {
            let device = collection.Item(index)?;
            let id = device_id(&device)?;
            devices.push(AudioDevice {
                name: device_name(&device).unwrap_or_else(|_| id.clone()),
                is_default: default
                    .as_ref()
                    .is_some_and(|(default_id, _)| id == *default_id),
                id,
            });
        }
        tracing::info!(
            active_render_devices = devices.len(),
            "number of active render devices found"
        );
        if let Some((id, name)) = default {
            tracing::info!(default_render_device_id = %id, default_render_device_name = %name, "default render device");
        } else {
            tracing::error!("No default render device was returned by Windows");
        }
        Ok(devices)
    }
}

pub fn open_output_device(id: &str) -> Result<IMMDevice> {
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .context("Could not create Windows audio device enumerator")?;
        enumerator
            .GetDevice(PCWSTR(wide.as_ptr()))
            .context("Selected Windows output device is unavailable")
    }
}

pub fn initialize_com() -> Result<ComApartment> {
    ComApartment::init()
}

pub fn describe_error(error: &anyhow::Error) -> String {
    for cause in error.chain() {
        if let Some(windows_error) = cause.downcast_ref::<WindowsError>() {
            return format!("{error}: {}", format_windows_error(windows_error));
        }
    }
    error.to_string()
}

fn format_windows_error(error: &WindowsError) -> String {
    format_hresult(error.code())
}

fn format_hresult(hresult: HRESULT) -> String {
    let message = hresult.message();
    let message = message.trim();
    format!(
        "0x{:08X}: {}",
        hresult.0 as u32,
        if message.is_empty() {
            "No Windows error text was provided"
        } else {
            message
        }
    )
}

unsafe fn device_id(device: &IMMDevice) -> Result<String> {
    let pointer = device.GetId()?;
    let value = pointer
        .to_string()
        .context("Windows output device returned an invalid ID")?;
    CoTaskMemFree(Some(pointer.0.cast()));
    Ok(value)
}

unsafe fn device_name(device: &IMMDevice) -> Result<String> {
    let property_key = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };
    let value = device
        .OpenPropertyStore(STGM_READ)?
        .GetValue(&property_key)?;
    let pointer = PropVariantToStringAlloc(&value)?;
    let name = pointer
        .to_string()
        .context("Windows output device returned an invalid friendly name")?;
    CoTaskMemFree(Some(pointer.0.cast()));
    Ok(name)
}
