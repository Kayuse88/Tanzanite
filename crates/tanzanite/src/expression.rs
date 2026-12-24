use crate::EnvValue;

/// Concatenate text, parameters and endpoint projections at workload launch.
///
/// An expression stores symbolic parts. Each consumer uses the address visible
/// from its own network. No shell expansion, parsing or escaping is performed.
/// Use [`expr!`](crate::expr) or build a value incrementally with [`Self::append`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReferenceExpression {
    // Keep this flat so validation and discovery see every referenced endpoint.
    parts: Vec<EnvValue>,
}

impl ReferenceExpression {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a literal, parameter, endpoint projection or another expression.
    #[must_use]
    pub fn append(mut self, value: impl Into<EnvValue>) -> Self {
        match value.into() {
            EnvValue::Expression(other) => self.parts.extend(other.parts),
            part => self.parts.push(part),
        }
        self
    }

    pub fn parts(&self) -> &[EnvValue] {
        &self.parts
    }
}

impl From<ReferenceExpression> for EnvValue {
    fn from(expression: ReferenceExpression) -> Self {
        Self::Expression(expression)
    }
}

impl From<&ReferenceExpression> for EnvValue {
    fn from(expression: &ReferenceExpression) -> Self {
        expression.clone().into()
    }
}

impl From<&EnvValue> for EnvValue {
    fn from(value: &EnvValue) -> Self {
        value.clone()
    }
}

/// Join values without a separator. Parameter values are resolved once per Host
/// run and endpoint values are resolved for each consuming workload.
///
/// ```
/// use tanzanite::{expr, ResourceBuilder};
///
/// let host = ResourceBuilder::new();
/// let user = host.add_parameter("db-user").default("app");
/// let password = host.add_secret("db-password");
/// let db = host.add_container("db", "postgres:17")
///     .endpoint("sql", 5432)
///     .env("POSTGRES_USER", user)
///     .env("POSTGRES_PASSWORD", password);
/// let sql = db.get_endpoint("sql");
/// db.connection_string(expr!(
///     "Host=", sql.host(), ";Port=", sql.port(),
///     ";Username=", user, ";Password=", password,
/// ));
/// host.add_process("api", "./api").reference(db);
/// host.validate()?;
/// # Ok::<(), anyhow::Error>(())
/// ```
#[macro_export]
macro_rules! expr {
    ($($part:expr),* $(,)?) => {
        $crate::ReferenceExpression::new()$(.append($part))*
    };
}

#[cfg(test)]
mod tests {
    use crate::{EnvValue, ResourceBuilder};

    #[test]
    fn nested_parts_are_flat_and_report_all_endpoint_dependencies() {
        let host = ResourceBuilder::new();
        let input = host.add_parameter("suffix");
        let external = host.add_connection_string("external");
        let left = host
            .add_process("left", "left")
            .http_endpoint("PORT")
            .get_endpoint("http");
        let right = host
            .add_container("right", "db")
            .endpoint("sql", 1234)
            .get_endpoint("sql");
        let url = expr!(left.url(), "/", input);
        let pair = expr!(&url, " ", right.address());
        let value = EnvValue::from(&pair);
        assert_eq!(value.endpoints().collect::<Vec<_>>(), [&left, &right]);
        assert_eq!(pair.parts().len(), 5);
        assert_eq!(url.parts().len(), 3);
        host.add_process("migrate", "run")
            .run_to_completion()
            .env("PAIR", pair);
        host.add_process("setup", "run")
            .run_to_completion()
            .reference(external)
            .env("VALUE", expr!("v=", input));
        host.validate().unwrap();
        let model = host.model();
        assert!(!model.is_pre_start_task(&model.resources[2]));
        assert!(model.is_pre_start_task(&model.resources[3]));
    }
}
