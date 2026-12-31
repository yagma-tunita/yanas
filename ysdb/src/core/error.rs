#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrCode {
    Ok = 0,
    Io = 1,
    Corrupt = 2,
    InvalidArg = 3,
    NotFound = 4,
    Exists = 5,
    Unsupported = 6,
    SqlSyntax = 7,
    SqlSemantic = 8,
    TypeMismatch = 9,
    Busy = 10,
    NoMem = 11,
    Internal = 12,
    Range = 13,
    ReadOnly = 14,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Err {
    code: ErrCode,
    detail: Option<String>,
}

impl Err {
    pub fn read_code(&self) -> ErrCode {
        self.code
    }

    pub fn read_detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    pub fn new(code: ErrCode, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self {
            code,
            detail: if detail.is_empty() {
                None
            } else {
                Some(detail)
            },
        }
    }

    pub fn bare(code: ErrCode) -> Self {
        Self { code, detail: None }
    }
}

impl std::fmt::Display for Err {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self.code {
            ErrCode::Ok => "OK",
            ErrCode::Io => "IO",
            ErrCode::Corrupt => "CORRUPT",
            ErrCode::InvalidArg => "INVALID_ARG",
            ErrCode::NotFound => "NOT_FOUND",
            ErrCode::Exists => "EXISTS",
            ErrCode::Unsupported => "UNSUPPORTED",
            ErrCode::SqlSyntax => "SQL_SYNTAX",
            ErrCode::SqlSemantic => "SQL_SEMANTIC",
            ErrCode::TypeMismatch => "TYPE",
            ErrCode::Busy => "BUSY",
            ErrCode::NoMem => "NOMEM",
            ErrCode::Internal => "INTERNAL",
            ErrCode::Range => "RANGE",
            ErrCode::ReadOnly => "READ_ONLY",
        };

        match &self.detail {
            Some(detail) => write!(f, "{}: {}", name, detail),
            None => f.write_str(name),
        }
    }
}

impl std::error::Error for Err {}

impl From<std::io::Error> for Err {
    fn from(error: std::io::Error) -> Self {
        Err::new(ErrCode::Io, error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_with_and_without_detail() {
        let a = Err::new(ErrCode::Corrupt, "bad crc");
        assert_eq!(a.to_string(), "CORRUPT: bad crc");
        let b = Err::bare(ErrCode::NotFound);
        assert_eq!(b.to_string(), "NOT_FOUND");
    }

    #[test]
    fn from_io_error() {
        let e: Err = std::io::Error::new(std::io::ErrorKind::NotFound, "gone").into();
        assert_eq!(e.read_code(), ErrCode::Io);
        assert!(e.read_detail().is_some());
        assert!(e.to_string().starts_with("IO: "));
    }
}
