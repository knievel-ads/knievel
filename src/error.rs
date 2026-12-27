use std::error::Error;

#[derive(Debug, thiserror::Error)]
#[error("{operation}")]
pub struct DbError {
    pub operation: &'static str,
    pub source: sqlx::Error,
}

impl DbError {
    pub fn during(operation: &'static str, source: sqlx::Error) -> Self {
        Self { operation, source }
    }
}

pub fn causes<'a>(
    error: &'a (dyn Error + 'static),
) -> impl Iterator<Item = &'a (dyn Error + 'static)> {
    std::iter::successors(Some(error), |&cause| cause.source())
}

pub fn error_chain(error: &(dyn Error + 'static)) -> String {
    causes(error)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_reads_from_the_operation_to_its_cause() {
        let error = DbError::during("lookup project", sqlx::Error::RowNotFound);
        assert_eq!(
            error_chain(&error),
            format!("lookup project: {}", sqlx::Error::RowNotFound)
        );
    }

    #[test]
    fn an_error_without_a_cause_is_its_own_chain() {
        assert_eq!(
            error_chain(&sqlx::Error::PoolClosed),
            sqlx::Error::PoolClosed.to_string()
        );
    }
}
