use thiserror::Error;

#[derive(Debug, Error)]
pub enum XtaskError {
    #[error("{action}")]
    Step {
        action: String,
        #[source]
        cause: Cause,
    },
    #[error("{0}")]
    Check(String),
}

#[derive(Debug, Error)]
#[error(transparent)]
pub enum Cause {
    Io(#[from] std::io::Error),
    Walk(#[from] walkdir::Error),
    Json(#[from] serde_json::Error),
    Yaml(#[from] serde_yaml::Error),
    TomlRead(#[from] toml::de::Error),
    Rust(#[from] syn::Error),
    Utf8(#[from] std::string::FromUtf8Error),
    Number(#[from] std::num::ParseIntError),
    Pattern(#[from] regex::Error),
    Xtask(Box<XtaskError>),
}

impl From<XtaskError> for Cause {
    fn from(error: XtaskError) -> Self {
        Self::Xtask(Box::new(error))
    }
}

impl XtaskError {
    pub fn step(action: impl Into<String>, cause: impl Into<Cause>) -> Self {
        Self::Step {
            action: action.into(),
            cause: cause.into(),
        }
    }
}

impl From<regex::Error> for XtaskError {
    fn from(error: regex::Error) -> Self {
        Self::step("compiling a pattern", error)
    }
}
