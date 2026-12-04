use super::AudioSource;
use anyhow::{anyhow, ensure, Context, Result};
use windows::{
    core::{Error as WindowsError, Interface, GUID, HRESULT, PCWSTR},
    Win32::{
        Media::Audio::{
            eCapture, eConsole, eRender, EDataFlow, IMMDevice, IMMDeviceEnumerator, IMMEndpoint,
            MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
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

impl AudioSource {
    fn data_flow(self) -> EDataFlow {
        match self {
            Self::System => eRender,
            Self::Microphone => eCapture,
        }
    }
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

/// Run on a blocking worker, returning only plain Rust data across threads.
pub fn enumerate(source: AudioSource) -> Result<Vec<AudioDevice>> {
    let _com = ComApartment::init()?;
    let flow = source.data_flow();
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .context("Could not create Windows audio device enumerator")?;
        let default_id = enumerator
            .GetDefaultAudioEndpoint(flow, eConsole)
            .ok()
            .and_then(|device| device_id(&device).ok());
        let collection = enumerator
            .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
            .context("Could not enumerate active Windows audio devices")?;
        let count = collection.GetCount()?;
        let mut devices = Vec::with_capacity(count as usize);
        for index in 0..count {
            let device = collection.Item(index)?;
            let id = device_id(&device)?;
            devices.push(AudioDevice {
                name: device_name(&device).unwrap_or_else(|_| id.clone()),
                is_default: default_id.as_ref().is_some_and(|default| id == *default),
                id,
            });
        }
        tracing::info!(
            ?source,
            active_devices = devices.len(),
            "Windows audio devices enumerated"
        );
        Ok(devices)
    }
}

pub fn open_device(id: &str, source: AudioSource) -> Result<IMMDevice> {
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .context("Could not create Windows audio device enumerator")?;
        let device = enumerator
            .GetDevice(PCWSTR(wide.as_ptr()))
            .context("Selected Windows audio device is unavailable")?;
        ensure!(
            device.cast::<IMMEndpoint>()?.GetDataFlow()? == source.data_flow(),
            "The selected Windows device does not match the requested audio source"
        );
        Ok(device)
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
    let value = pointer.to_string();
    CoTaskMemFree(Some(pointer.0.cast()));
    value.context("Windows audio device returned an invalid ID")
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
    let name = pointer.to_string();
    CoTaskMemFree(Some(pointer.0.cast()));
    name.context("Windows audio device returned an invalid friendly name")
}
