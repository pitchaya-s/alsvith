use alsvith_local::config::ProviderKind;
use clap::ValueEnum;

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub(crate) enum Method {
    Openai,
    OpenaiApi,
    Anthropic,
    Local,
    Gemini,
    GeminiOauth,
    Openrouter,
    OpenrouterApi,
    Deepseek,
    Groq,
    Mistral,
    Xai,
}

pub(super) const METHODS: &[Method] = &[
    Method::Openai,
    Method::OpenaiApi,
    Method::Anthropic,
    Method::Local,
    Method::Gemini,
    Method::Openrouter,
    Method::GeminiOauth,
    Method::OpenrouterApi,
    Method::Deepseek,
    Method::Groq,
    Method::Mistral,
    Method::Xai,
];

pub(crate) struct ApiMethod {
    pub kind: ProviderKind,
    pub variable: &'static str,
    pub base: Option<&'static str>,
    pub hosted_tools: bool,
}

impl Method {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::OpenaiApi => "openai-api",
            Self::Anthropic => "anthropic",
            Self::Local => "local",
            Self::Gemini => "gemini",
            Self::GeminiOauth => "gemini-oauth",
            Self::Openrouter => "openrouter",
            Self::OpenrouterApi => "openrouter-api",
            Self::Deepseek => "deepseek",
            Self::Groq => "groq",
            Self::Mistral => "mistral",
            Self::Xai => "xai",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Openai => "Continue with ChatGPT",
            Self::OpenaiApi => "OpenAI API key",
            Self::Anthropic => "Anthropic API key",
            Self::Local => "Local or compatible endpoint",
            Self::Gemini => "Gemini API key",
            Self::GeminiOauth => "Google account for Gemini (Google Cloud OAuth)",
            Self::Openrouter => "Continue with OpenRouter",
            Self::OpenrouterApi => "OpenRouter API key",
            Self::Deepseek => "DeepSeek API key",
            Self::Groq => "Groq API key",
            Self::Mistral => "Mistral API key",
            Self::Xai => "xAI API key",
        }
    }

    pub(crate) fn api(self) -> Option<ApiMethod> {
        use ProviderKind::*;
        let (kind, variable, base) = match self {
            Self::Openai | Self::Openrouter | Self::GeminiOauth => return None,
            Self::OpenaiApi => (OpenaiResponses, "OPENAI_API_KEY", None),
            Self::Anthropic => (Anthropic, "ANTHROPIC_API_KEY", None),
            Self::Local => (OpenaiCompatible, "MODEL_API_KEY", None),
            Self::Gemini => (Gemini, "GEMINI_API_KEY", None),
            Self::OpenrouterApi => (Openrouter, "OPENROUTER_API_KEY", None),
            Self::Deepseek => (
                OpenaiCompatible,
                "DEEPSEEK_API_KEY",
                Some("https://api.deepseek.com"),
            ),
            Self::Groq => (
                OpenaiCompatible,
                "GROQ_API_KEY",
                Some("https://api.groq.com/openai/v1"),
            ),
            Self::Mistral => (
                OpenaiCompatible,
                "MISTRAL_API_KEY",
                Some("https://api.mistral.ai/v1"),
            ),
            Self::Xai => (OpenaiCompatible, "XAI_API_KEY", Some("https://api.x.ai/v1")),
        };
        Some(ApiMethod {
            kind,
            variable,
            base,
            hosted_tools: base.is_some(),
        })
    }
}
