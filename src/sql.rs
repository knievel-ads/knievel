use sqlx::Error as SqlxError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PgErrorKind {
    UniqueViolation { constraint: Option<String> },
    ForeignKeyViolation { constraint: Option<String> },
    CheckViolation { constraint: Option<String> },
    NotNullViolation,
    Other,
}

impl PgErrorKind {
    pub fn is_external_id_conflict(&self) -> bool {
        match self {
            PgErrorKind::UniqueViolation {
                constraint: Some(c),
            } => c.contains("external_id"),
            PgErrorKind::UniqueViolation { constraint: None }
            | PgErrorKind::ForeignKeyViolation { .. }
            | PgErrorKind::CheckViolation { .. }
            | PgErrorKind::NotNullViolation
            | PgErrorKind::Other => false,
        }
    }

    pub fn is_unique_violation(&self) -> bool {
        matches!(self, PgErrorKind::UniqueViolation { .. })
    }

    pub fn is_fk_violation(&self) -> bool {
        matches!(self, PgErrorKind::ForeignKeyViolation { .. })
    }

    pub fn is_check_violation(&self) -> bool {
        matches!(self, PgErrorKind::CheckViolation { .. })
    }

    pub fn constraint(&self) -> Option<&str> {
        match self {
            PgErrorKind::UniqueViolation { constraint }
            | PgErrorKind::ForeignKeyViolation { constraint }
            | PgErrorKind::CheckViolation { constraint } => constraint.as_deref(),
            PgErrorKind::NotNullViolation | PgErrorKind::Other => None,
        }
    }

    pub fn as_batch_detail(&self) -> (&'static str, Option<&'static str>) {
        match self {
            PgErrorKind::ForeignKeyViolation { .. } => {
                ("fk_not_found", Some("foreign key reference does not exist"))
            }
            PgErrorKind::UniqueViolation { .. } => (
                "unique_violation",
                Some("unique constraint violated for this row"),
            ),
            PgErrorKind::CheckViolation { .. }
            | PgErrorKind::NotNullViolation
            | PgErrorKind::Other => ("validation_failed", None),
        }
    }
}

pub fn classify_pg_error(err: &SqlxError) -> PgErrorKind {
    let Some(db_err) = err.as_database_error() else {
        return PgErrorKind::Other;
    };
    let code = match db_err.code() {
        Some(c) => c,
        None => return PgErrorKind::Other,
    };
    let constraint = db_err.constraint().map(str::to_string);
    match code.as_ref() {
        "23505" => PgErrorKind::UniqueViolation { constraint },
        "23503" => PgErrorKind::ForeignKeyViolation { constraint },
        "23514" => PgErrorKind::CheckViolation { constraint },
        "23502" => PgErrorKind::NotNullViolation,
        _ => PgErrorKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_has_no_constraint() {
        let k = PgErrorKind::Other;
        assert_eq!(k.constraint(), None);
        assert!(!k.is_unique_violation());
        assert!(!k.is_fk_violation());
        assert!(!k.is_external_id_conflict());
    }

    #[test]
    fn external_id_constraint_is_recognized() {
        let k = PgErrorKind::UniqueViolation {
            constraint: Some("advertisers_project_id_external_id_key".into()),
        };
        assert!(
            k.is_external_id_conflict(),
            "any unique constraint name containing 'external_id' is treated as the public 409"
        );
        assert!(k.is_unique_violation());
    }

    #[test]
    fn pk_unique_violation_is_not_external_id_conflict() {
        let k = PgErrorKind::UniqueViolation {
            constraint: Some("projects_pkey".into()),
        };
        assert!(!k.is_external_id_conflict());
        assert!(k.is_unique_violation());
    }

    #[test]
    fn unique_violation_without_constraint_is_not_external_id_conflict() {
        let k = PgErrorKind::UniqueViolation { constraint: None };
        assert!(!k.is_external_id_conflict());
        assert!(k.is_unique_violation());
    }

    #[test]
    fn batch_detail_shape_matches_legacy() {
        assert_eq!(
            PgErrorKind::ForeignKeyViolation { constraint: None }.as_batch_detail(),
            ("fk_not_found", Some("foreign key reference does not exist"))
        );
        assert_eq!(
            PgErrorKind::UniqueViolation { constraint: None }.as_batch_detail(),
            (
                "unique_violation",
                Some("unique constraint violated for this row")
            )
        );
        assert_eq!(
            PgErrorKind::Other.as_batch_detail(),
            ("validation_failed", None)
        );
    }
}
