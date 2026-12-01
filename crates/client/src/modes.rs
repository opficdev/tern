//! The runtime and interaction modes a thread can run in.
//!
//! Ported from `runtimeModeConfig` and `resolveCompatibleRuntimeMode` in
//! `upstream/apps/web/src/components/chat/runtimeModeConfig.ts`.

use tern_text::Locale;

/// A runtime mode, with what the web client calls it, in English and Korean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeMode {
    pub id: &'static str,
    label: [&'static str; 2],
    description: [&'static str; 2],
}

impl RuntimeMode {
    pub fn label(&self, locale: Locale) -> &'static str {
        self.label[locale as usize]
    }

    pub fn description(&self, locale: Locale) -> &'static str {
        self.description[locale as usize]
    }
}

/// Every runtime mode, from the most careful to the most free.
pub const RUNTIME_MODES: [RuntimeMode; 4] = [
    RuntimeMode {
        id: "approval-required",
        label: ["Supervised", "확인 후 실행"],
        description: [
            "Ask before commands and file changes.",
            "명령과 파일 변경 전에 물어봐요.",
        ],
    },
    RuntimeMode {
        id: "auto-accept-edits",
        label: ["Auto-accept edits", "편집 자동 승인"],
        description: [
            "Auto-approve edits, ask before other actions.",
            "편집은 자동으로 승인하고 다른 작업은 물어봐요.",
        ],
    },
    RuntimeMode {
        id: "auto",
        label: ["Auto", "자동"],
        description: [
            "Supported providers approve routine actions; others still ask.",
            "지원하는 AI 서비스에서는 일상적인 작업을 자동으로 승인하고 나머지는 물어봐요.",
        ],
    },
    RuntimeMode {
        id: "full-access",
        label: ["Full access", "전체 접근"],
        description: [
            "Allow commands and edits without prompts.",
            "명령과 편집을 묻지 않고 허용해요.",
        ],
    },
];

pub const DEFAULT_INTERACTION_MODE: &str = "default";
pub const PLAN_INTERACTION_MODE: &str = "plan";

/// The modes a provider supports, all when it names none.
pub fn runtime_modes(supported: Option<&[String]>) -> Vec<RuntimeMode> {
    RUNTIME_MODES
        .into_iter()
        .filter(|mode| match supported {
            Some(supported) if !supported.is_empty() => supported.iter().any(|id| id == mode.id),
            _ => true,
        })
        .collect()
}

/// What a runtime mode is called, or its id for one tern does not know.
pub fn runtime_mode_label(id: &str, locale: Locale) -> &str {
    RUNTIME_MODES
        .iter()
        .find(|mode| mode.id == id)
        .map_or(id, |mode| mode.label(locale))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(modes: Vec<RuntimeMode>) -> Vec<&'static str> {
        modes.into_iter().map(|mode| mode.id).collect()
    }

    #[test]
    fn a_provider_that_names_no_modes_supports_all() {
        assert_eq!(runtime_modes(None).len(), 4);
        assert_eq!(runtime_modes(Some(&[])).len(), 4);
    }

    #[test]
    fn a_provider_narrows_the_modes_in_their_usual_order() {
        let supported = ["full-access".to_owned(), "approval-required".to_owned()];
        assert_eq!(
            ids(runtime_modes(Some(&supported))),
            ["approval-required", "full-access"]
        );
    }

    #[test]
    fn an_unknown_mode_goes_by_its_id() {
        assert_eq!(
            runtime_mode_label("auto-accept-edits", Locale::English),
            "Auto-accept edits"
        );
        assert_eq!(runtime_mode_label("later", Locale::Korean), "later");
    }
}
