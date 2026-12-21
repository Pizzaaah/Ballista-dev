#![allow(unused_imports)]

pub mod core_rpc;
pub mod plugin;
pub mod runtime;

pub use plugin::{
    ActionContext, ActionDescriptor, BallistaAction, BallistaPlugin, BrightnessOp, ConfigChange,
    ConfigContext, DeckDeviceInfo, HostCommand, LabelPos, MultiActionStep, PageNav, SlotSurface,
    TargetCaps, BALLISTA_CORE_BASELINE_VERSION, BALLISTA_CORE_MARKET_ID, BALLISTA_CORE_PLUGIN_ID,
    BALLISTA_CORE_PLUGIN_NAME,
};
pub use runtime::NativePluginHost;
