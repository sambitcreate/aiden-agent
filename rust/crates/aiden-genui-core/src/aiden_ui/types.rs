//! Aiden UI ("Tier A") types (`renderer/shared/aiden-ui/types.ts`).

use aiden_json::{Object, Value};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// `AIDEN_UI_CATALOG_VERSION`.
pub const AIDEN_UI_CATALOG_VERSION: u32 = 1;

/// `AIDEN_UI_LIMITS`.
#[derive(Debug, Clone, Copy)]
pub struct AidenUiLimits {
    /// Max nodes in a tree.
    pub nodes: usize,
    /// Max nesting depth.
    pub depth: usize,
    /// Max bytes for `dataJson`.
    pub data_bytes: usize,
    /// Max bytes for serialized `tree`.
    pub tree_bytes: usize,
    /// Max native visuals per response.
    pub per_response: usize,
    /// Max native visuals per chat.
    pub per_chat: usize,
    /// Max `<Each>` iterations per loop.
    pub each_iterations: usize,
    /// Max bytes for serialized `state`.
    pub state_bytes: usize,
    /// Max UTF-16 chars for `fallbackText`.
    pub fallback_chars: usize,
}

/// `AIDEN_UI_LIMITS` constant.
pub const AIDEN_UI_LIMITS: AidenUiLimits = AidenUiLimits {
    nodes: 2000,
    depth: 24,
    data_bytes: 64 * 1024,
    tree_bytes: 256 * 1024,
    per_response: 8,
    per_chat: 60,
    each_iterations: 500,
    state_bytes: 4096,
    fallback_chars: 4000,
};

/// `AidenUiExprV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum AidenUiExprV1 {
    /// Literal primitive.
    Lit {
        /// Literal value (string, number, bool, null).
        v: serde_json::Value,
    },
    /// Variable `$name`.
    Var {
        /// Binding name.
        name: String,
    },
    /// Property access `of[key]`.
    Get {
        /// Base expression.
        of: Box<AidenUiExprV1>,
        /// Key expression.
        key: Box<AidenUiExprV1>,
    },
    /// Binary op.
    Bin {
        /// Operator.
        o: String,
        /// Left operand.
        l: Box<AidenUiExprV1>,
        /// Right operand.
        r: Box<AidenUiExprV1>,
    },
    /// Logical negation.
    Not {
        /// Operand.
        e: Box<AidenUiExprV1>,
    },
    /// Ternary conditional.
    If {
        /// Condition.
        test: Box<AidenUiExprV1>,
        /// True branch.
        then: Box<AidenUiExprV1>,
        /// False branch.
        #[serde(rename = "else")]
        otherwise: Box<AidenUiExprV1>,
    },
    /// Built-in function call.
    Call {
        /// Function name.
        #[serde(rename = "fn")]
        func: String,
        /// Arguments.
        a: Vec<AidenUiExprV1>,
    },
    /// Constant JSON object or array literal.
    Json {
        /// Constant JSON value.
        v: serde_json::Value,
    },
}

/// `AidenUiActionV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "lowercase")]
pub enum AidenUiActionV1 {
    /// Suggest a follow-up prompt.
    Send {
        /// Prompt text expression.
        text: AidenUiExprV1,
    },
    /// Update a state key.
    Set {
        /// State key name.
        key: String,
        /// New value expression.
        value: AidenUiExprV1,
    },
    /// Open an https URL.
    Open {
        /// URL expression.
        url: AidenUiExprV1,
    },
    /// Copy text to clipboard.
    Copy {
        /// Text expression.
        text: AidenUiExprV1,
    },
    /// Workspace artifact: put text in composer.
    Compose {
        /// Text expression.
        text: AidenUiExprV1,
    },
    /// Workspace artifact: invoke named action.
    Run {
        /// Action name.
        name: String,
        /// Argument expressions.
        a: Vec<AidenUiExprV1>,
    },
}

/// `AidenUiPropValueV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AidenUiPropValueV1 {
    /// Expression value.
    Expr(AidenUiExprV1),
    /// Action value.
    Action(AidenUiActionV1),
}

impl AidenUiPropValueV1 {
    /// Borrow as an expression if this is one.
    pub fn as_expr(&self) -> Option<&AidenUiExprV1> {
        match self {
            Self::Expr(e) => Some(e),
            Self::Action(_) => None,
        }
    }

    /// Borrow as an action if this is one.
    pub fn as_action(&self) -> Option<&AidenUiActionV1> {
        match self {
            Self::Action(a) => Some(a),
            Self::Expr(_) => None,
        }
    }
}

/// `AidenUiNodeV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AidenUiNodeV1 {
    /// Component name, `#text`, or `#expr`.
    pub t: String,
    /// Stable index key (`"0.2.1"`).
    pub k: String,
    /// Props.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p: Option<IndexMap<String, AidenUiPropValueV1>>,
    /// Children.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub c: Option<Vec<AidenUiNodeV1>>,
    /// Inline text for `#text`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub s: Option<String>,
    /// Inline expression for `#expr`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub e: Option<AidenUiExprV1>,
}

/// `ChatUiVisualV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatUiVisualV1 {
    /// Always 1.
    pub version: u32,
    /// Always `"ui"`.
    pub kind: String,
    /// Visual id.
    pub id: String,
    /// Producing public tool call id (`call-N`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Visual title.
    pub title: String,
    /// Always 1.
    pub catalog_version: u32,
    /// Root `<Visual>` node.
    pub tree: AidenUiNodeV1,
    /// JSON object string of `<Data>` bindings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_json: Option<String>,
    /// Local state snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<IndexMap<String, serde_json::Value>>,
    /// Plain-text fallback rendering.
    pub fallback_text: String,
    /// Optional `"wide"` layout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
}

impl ChatUiVisualV1 {
    /// Serialize to `aiden_json::Value` in TS key order.
    pub fn to_aiden_value(&self) -> Value {
        let json = serde_json::to_string(self).unwrap_or_else(|_| "{}".to_owned());
        aiden_json::parse(&json).unwrap_or_else(|_| Value::Object(Object::new()))
    }
}

/// `AidenUiDiagnosticCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AidenUiDiagnosticCode {
    /// Unknown catalog element.
    UnknownElement,
    /// Unknown prop on element.
    UnknownProp,
    /// Invalid literal prop value.
    InvalidLiteral,
    /// Invalid expression syntax.
    InvalidExpression,
    /// Size or depth limit exceeded.
    Limit,
    /// Parser auto-recovered.
    Recovered,
    /// `<Data>` block invalid.
    DataInvalid,
    /// Disallowed child element.
    BadChild,
}

/// `AidenUiDiagnostic`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AidenUiDiagnostic {
    /// Diagnostic code.
    pub code: AidenUiDiagnosticCode,
    /// Human-readable message.
    pub message: String,
    /// Optional element name or key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}
