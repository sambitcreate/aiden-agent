//! Aiden UI ("Tier A") native visual contract, AUM parser, expression engine, compiler,
//! validator, evaluator, and fallback text (`renderer/shared/aiden-ui/*`).

pub mod catalog;
pub mod compile;
pub mod evaluate;
pub mod expression;
pub mod fallback_text;
pub mod parse;
pub mod types;
pub mod validate;
pub mod visual;

pub use catalog::{AIDEN_UI_ICONS, CatalogEntry, PropKind, catalog_entry, is_aiden_ui_icon};
pub use compile::{CompileAumOptions, CompiledAum, compile_aum};
pub use evaluate::{AidenUiScope, evaluate, format_value, truthy};
pub use expression::{AIDEN_UI_BINARY_OPERATORS, AIDEN_UI_FUNCTIONS, is_aiden_ui_name, parse_expression};
pub use fallback_text::{FallbackTextOptions, fallback_text_for};
pub use parse::{AumAttr, AumAttrValue, AumElement, AumNode, parse_aum};
pub use types::{
    AIDEN_UI_CATALOG_VERSION, AIDEN_UI_LIMITS, AidenUiActionV1, AidenUiDiagnostic, AidenUiDiagnosticCode,
    AidenUiExprV1, AidenUiLimits, AidenUiNodeV1, AidenUiPropValueV1, ChatUiVisualV1,
};
pub use validate::{CompiledAumParts, ValidateCompiledAumOptions, ValidatedCompiledAum, validate_compiled_aum};
pub use visual::{
    UiVisualStateUpdate, is_wire_safe_key, parse_aiden_ui_state, parse_chat_ui_visual_v1, parse_chat_ui_visuals,
    parse_ui_visual_state_update,
};
