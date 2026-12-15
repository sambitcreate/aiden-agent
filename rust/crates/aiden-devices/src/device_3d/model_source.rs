//! Bundled device model sources and the model-slot lifecycle. Port of
//! `renderer/lib/device-3d/model-source.ts` and `device-model-assets.ts`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::client::AbortSignal;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceAssetModelId {
    Iphone18Pro,
    Iphone18ProMax,
    IpadPro13M5,
    IphoneDuo,
}

impl DeviceAssetModelId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Iphone18Pro => "iphone-18-pro",
            Self::Iphone18ProMax => "iphone-18-pro-max",
            Self::IpadPro13M5 => "ipad-pro-13-m5",
            Self::IphoneDuo => "iphone-duo",
        }
    }
    pub fn file(self) -> &'static str {
        match self {
            Self::Iphone18Pro => "iphone-18-pro.glb",
            Self::Iphone18ProMax => "iphone-18-pro-max.glb",
            Self::IpadPro13M5 => "ipad-pro-13-m5.glb",
            Self::IphoneDuo => "iphone-duo.glb",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceModelSource {
    pub id: DeviceAssetModelId,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceAccessorySource {
    pub model_id: DeviceAssetModelId,
    pub url: String,
}

pub const ACCESSORY_ID_MAGIC_KEYBOARD: &str = "ipad-pro-13-m5-magic-keyboard";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceAssetSource {
    Model(DeviceModelSource),
    Accessory(DeviceAccessorySource),
}

impl DeviceAssetSource {
    pub fn id(&self) -> &'static str {
        match self {
            Self::Model(source) => source.id.as_str(),
            Self::Accessory(_) => ACCESSORY_ID_MAGIC_KEYBOARD,
        }
    }
    pub fn url(&self) -> &str {
        match self {
            Self::Model(source) => &source.url,
            Self::Accessory(source) => &source.url,
        }
    }
    pub fn model_id(&self) -> DeviceAssetModelId {
        match self {
            Self::Model(source) => source.id,
            Self::Accessory(source) => source.model_id,
        }
    }
    pub fn source_model_id(&self) -> DeviceAssetModelId {
        self.model_id()
    }
    pub fn same_request(&self, other: &Self) -> bool {
        self.id() == other.id() && self.url() == other.url()
    }
    pub fn same_model(&self, id: DeviceAssetModelId) -> bool {
        matches!(self, Self::Model(_)) && self.model_id() == id
    }
}

/// Match actual hardware; never stretch an available model to impersonate another device.
pub fn resolve_device_asset_model_id(platform: &str, name: &str) -> Option<DeviceAssetModelId> {
    if platform != "ios" {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "iphone duo" => Some(DeviceAssetModelId::IphoneDuo),
        "iphone 18 pro max" => Some(DeviceAssetModelId::Iphone18ProMax),
        "iphone 18 pro" => Some(DeviceAssetModelId::Iphone18Pro),
        "ipad pro 13-inch (m5)" => Some(DeviceAssetModelId::IpadPro13M5),
        _ => None,
    }
}

/// Only the 13-inch iPad Pro (M5) model has an accessory: its Magic Keyboard.
pub fn device_has_keyboard_accessory(id: Option<DeviceAssetModelId>) -> bool {
    id == Some(DeviceAssetModelId::IpadPro13M5)
}

pub fn device_model_source(id: DeviceAssetModelId) -> DeviceModelSource {
    DeviceModelSource { id, url: format!("assets/devices/models/{}", id.file()) }
}

pub fn device_model_source_opt(id: Option<DeviceAssetModelId>) -> Option<DeviceModelSource> {
    id.map(device_model_source)
}

/// The Magic Keyboard, for the model it belongs to.
pub fn device_keyboard_source(id: Option<DeviceAssetModelId>) -> Option<DeviceAccessorySource> {
    if id == Some(DeviceAssetModelId::IpadPro13M5) {
        return Some(DeviceAccessorySource {
            model_id: DeviceAssetModelId::IpadPro13M5,
            url: "assets/devices/models/ipad-pro-13-m5-magic-keyboard.glb".to_string(),
        });
    }
    None
}

/// A disposable loaded model handle. Cloning is cheap and shares the underlying resources.
pub trait ModelResource: Clone {
    fn dispose(&self);
}

pub type ModelCompletion<T> = Box<dyn FnOnce(Result<T, String>)>;
pub type ModelLoadFn<T> = Box<dyn FnMut(&DeviceAssetSource, AbortSignal, ModelCompletion<T>)>;

struct SlotRequest {
    id: u64,
    source: DeviceAssetSource,
    signal: AbortSignal,
}

struct SlotInner<T: ModelResource> {
    load: Option<ModelLoadFn<T>>,
    install: Box<dyn FnMut(Option<T>) -> Result<(), String>>,
    on_error: Option<Box<dyn FnMut(String)>>,
    current: Option<T>,
    request: Option<SlotRequest>,
    next_id: u64,
    disposed: bool,
}

/// Each request owns its result. A cancelled or superseded parse must still release its resources.
pub struct DeviceModelSlot<T: ModelResource> {
    inner: Rc<RefCell<SlotInner<T>>>,
}

impl<T: ModelResource + 'static> DeviceModelSlot<T> {
    pub fn new(
        load: impl FnMut(&DeviceAssetSource, AbortSignal, ModelCompletion<T>) + 'static,
        install: impl FnMut(Option<T>) -> Result<(), String> + 'static,
        on_error: Option<Box<dyn FnMut(String)>>,
    ) -> Self {
        Self {
            inner: Rc::new(RefCell::new(SlotInner {
                load: Some(Box::new(load)),
                install: Box::new(install),
                on_error,
                current: None,
                request: None,
                next_id: 0,
                disposed: false,
            })),
        }
    }

    fn handle_completion(inner: Rc<RefCell<SlotInner<T>>>, id: u64, result: Result<T, String>) {
        let (disposed, matches) = {
            let state = inner.borrow();
            (state.disposed, state.request.as_ref().is_some_and(|request| request.id == id))
        };
        if disposed || !matches {
            if let Ok(model) = result {
                model.dispose();
            }
            return;
        }
        match result {
            Ok(model) => {
                let installed = {
                    let mut state = inner.borrow_mut();
                    (state.install)(Some(model.clone()))
                };
                match installed {
                    Ok(()) => {
                        inner.borrow_mut().current = Some(model);
                    }
                    Err(cause) => {
                        {
                            let mut state = inner.borrow_mut();
                            let _ignored = (state.install)(None);
                            state.request = None;
                            if let Some(on_error) = state.on_error.as_mut() {
                                on_error(cause);
                            }
                        }
                        model.dispose();
                    }
                }
            }
            Err(cause) => {
                let mut state = inner.borrow_mut();
                if !state.disposed && state.request.as_ref().is_some_and(|request| request.id == id) {
                    state.request = None;
                    if let Some(on_error) = state.on_error.as_mut() {
                        on_error(cause);
                    }
                }
            }
        }
    }

    fn clear_current(&mut self) {
        let current = {
            let mut state = self.inner.borrow_mut();
            if state.current.is_some() {
                let _ignored = (state.install)(None);
            }
            state.current.take()
        };
        if let Some(current) = current {
            current.dispose();
        }
    }

    pub fn set(&mut self, source: Option<DeviceAssetSource>) {
        {
            let mut state = self.inner.borrow_mut();
            if state.disposed {
                return;
            }
            let same = match (source.as_ref(), state.request.as_ref()) {
                (None, None) => true,
                (Some(next), Some(request)) => next.same_request(&request.source),
                _ => false,
            };
            if same {
                return;
            }
            if let Some(request) = state.request.take() {
                request.signal.abort();
            }
        }
        self.clear_current();
        let Some(source) = source else { return };
        let signal = AbortSignal::new();
        let id = {
            let mut state = self.inner.borrow_mut();
            state.next_id += 1;
            let id = state.next_id;
            state.request = Some(SlotRequest { id, source: source.clone(), signal: signal.clone() });
            id
        };
        let weak = Rc::downgrade(&self.inner);
        let completion: ModelCompletion<T> = Box::new(move |result| {
            if let Some(inner) = weak.upgrade() {
                Self::handle_completion(inner, id, result);
            } else if let Ok(model) = result {
                model.dispose();
            }
        });
        let mut load = self.inner.borrow_mut().load.take();
        if let Some(load) = load.as_mut() {
            load(&source, signal, completion);
        }
        self.inner.borrow_mut().load = load;
    }

    pub fn dispose(&mut self) {
        let was_disposed = {
            let mut state = self.inner.borrow_mut();
            if state.disposed {
                true
            } else {
                state.disposed = true;
                if let Some(request) = state.request.take() {
                    request.signal.abort();
                }
                state.load = None;
                false
            }
        };
        if was_disposed {
            return;
        }
        self.clear_current();
    }
}
