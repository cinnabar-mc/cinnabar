//! Explicitly unsupported script calls.
use super::*;

impl Program {
    /// Parses `source`; `None` when it does not parse or calls outside the implemented
    /// expression grammar.
    pub(crate) fn parse_supported(source: &str, interner: &mut Interner) -> Option<Self> {
        let statements = parse_statements(source, interner)?;
        statements
            .iter()
            .all(supported)
            .then(|| Self::compile(&statements))
    }
}

/// Walks the bounded parsed tree once at pack admission.
fn supported(expression: &Expr) -> bool {
    match expression {
        Expr::Neg(value)
        | Expr::Not(value)
        | Expr::AssignVar(_, value)
        | Expr::AssignTemp(_, value)
        | Expr::Return(value) => supported(value),
        Expr::Bin(_, left, right) | Expr::Coalesce(left, right) => {
            supported(left) && supported(right)
        }
        Expr::Cond(condition, yes, no) => supported(condition) && supported(yes) && supported(no),
        Expr::Call(None, _) => false,
        Expr::Call(_, arguments) => arguments.iter().all(supported),
        _ => true,
    }
}
