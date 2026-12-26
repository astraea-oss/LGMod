use std::fmt;

/// What the caller can do about a failed sign-in, renewal or launch check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// A service cannot be reached or is overloaded. The account stays valid.
    Unavailable,
    /// The stored sign-in no longer works.
    SignInAgain,
    /// The account does not own Minecraft: Java Edition, or this is unproven.
    NotOwned,
    /// Anything else the user has to resolve.
    Refused,
}

/// Always written for the user, and never quotes a response or a token.
#[derive(Debug)]
pub struct AuthError {
    pub problem: Problem,
    message: String,
}

impl AuthError {
    fn new(problem: Problem, message: impl Into<String>) -> Self {
        Self {
            problem,
            message: message.into(),
        }
    }
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(Problem::Unavailable, message)
    }
    pub fn sign_in_again(message: impl Into<String>) -> Self {
        Self::new(Problem::SignInAgain, message)
    }
    pub fn not_owned(message: impl Into<String>) -> Self {
        Self::new(Problem::NotOwned, message)
    }
    pub fn refused(message: impl Into<String>) -> Self {
        Self::new(Problem::Refused, message)
    }
}

impl fmt::Display for AuthError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for AuthError {}

/// Account database failures; these carry SQLite text, never account data.
impl From<anyhow::Error> for AuthError {
    fn from(error: anyhow::Error) -> Self {
        Self::refused(format!("{error:#}"))
    }
}

impl From<AuthError> for tonic::Status {
    fn from(error: AuthError) -> Self {
        match error.problem {
            Problem::Unavailable => Self::unavailable(error.message),
            Problem::SignInAgain => Self::unauthenticated(error.message),
            Problem::NotOwned | Problem::Refused => Self::failed_precondition(error.message),
        }
    }
}
