//! An IRI written from a template, as `fossil-sql`'s query writes it: each
//! value the template interpolates IRI-safe (R2RML §7.3, which RML-Core's
//! templates follow), the template's own text as the author wrote it, and an
//! IRI read from a column whole (R2RML's `rr:column` of `rr:IRI` term type).

use std::sync::{Arc, LazyLock};

use datafusion::arrow::array::{Array, ArrayRef, StringArray};
use datafusion::arrow::datatypes::DataType;
use datafusion::common::ScalarValue;
use datafusion::common::cast::as_string_array;
use datafusion::logical_expr::{
    ColumnarValue, Expr as DfExpr, Operator, ScalarUDF, Volatility, binary_expr, cast, create_udf,
    lit,
};
use fossil_mir::Expr;

use crate::render;

/// `expr` in an IRI's slot: a subject, an edge's end, a property whose term
/// is an IRI.
pub(crate) fn iri(e: &Expr<'_>) -> datafusion::error::Result<DfExpr> {
    Ok(match e {
        Expr::Concat(..) => {
            let mut leaves = Vec::new();
            concat_leaves(e, &mut leaves);
            let mut out: Option<DfExpr> = None;
            for leaf in leaves {
                let part = match leaf {
                    Expr::LitString(s) => lit(s.to_string()),
                    leaf => UDF.call(vec![cast(render(leaf)?, DataType::Utf8)]),
                };
                out = Some(match out {
                    Some(acc) => binary_expr(acc, Operator::StringConcat, part),
                    None => part,
                });
            }
            out.unwrap_or_else(|| lit(""))
        }
        Expr::Ternary {
            cond,
            then,
            otherwise,
            ..
        } => datafusion::prelude::when(render(cond)?, iri(then)?).otherwise(iri(otherwise)?)?,
        Expr::Assert { inner, .. } => iri(inner)?,
        e => render(e)?,
    })
}

/// The leaves of a `Concat` chain, left to right.
fn concat_leaves<'a, 'db>(e: &'a Expr<'db>, out: &mut Vec<&'a Expr<'db>>) {
    match e {
        Expr::Concat(a, b) => {
            concat_leaves(a, out);
            concat_leaves(b, out);
        }
        Expr::Assert { inner, .. } if matches!(**inner, Expr::Concat(..)) => {
            concat_leaves(inner, out);
        }
        e => out.push(e),
    }
}

/// The function a hole is written through. `DataFusion` has no function of
/// it, and `fossil-sql` writes the same rule as SQL.
static UDF: LazyLock<ScalarUDF> = LazyLock::new(|| {
    create_udf(
        "fossil_iri_safe",
        vec![DataType::Utf8],
        DataType::Utf8,
        Volatility::Immutable,
        Arc::new(|args: &[ColumnarValue]| match &args[0] {
            ColumnarValue::Scalar(ScalarValue::Utf8(v)) => Ok(ColumnarValue::Scalar(
                ScalarValue::Utf8(v.as_deref().map(iri_safe)),
            )),
            ColumnarValue::Scalar(other) => Err(datafusion::error::DataFusionError::Internal(
                format!("fossil_iri_safe takes text, and was given {other:?}"),
            )),
            ColumnarValue::Array(array) => {
                let text = as_string_array(array)?;
                let out: StringArray = (0..text.len())
                    .map(|i| (!text.is_null(i)).then(|| iri_safe(text.value(i))))
                    .collect();
                Ok(ColumnarValue::Array(Arc::new(out) as ArrayRef))
            }
        }),
    )
});

/// `text` IRI-safe, as R2RML §7.3 defines it: every character outside RFC
/// 3987's `iunreserved` percent-encoded. `iunreserved` is ASCII's letters,
/// digits, `-`, `.`, `_` and `~`, and `ucschar`, which this takes as every
/// non-ASCII character; an ASCII character outside it is one UTF-8 octet,
/// written `%` and two uppercase hex digits.
#[must_use]
pub fn iri_safe(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if !c.is_ascii() || c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~') {
            out.push(c);
        } else {
            let _ = write!(out, "%{:02X}", c as u32);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::iri_safe;

    #[test]
    fn a_template_value_is_written_iri_safe() {
        for (value, safe) in [
            ("Hello World", "Hello%20World"),
            ("a,b(c)", "a%2Cb%28c%29"),
            ("A-z0_9.~", "A-z0_9.~"),
            ("100%/?#", "100%25%2F%3F%23"),
            ("alice@shop.example", "alice%40shop.example"),
            ("Bjørn né", "Bjørn%20né"),
            ("", ""),
        ] {
            assert_eq!(iri_safe(value), safe, "{value}");
        }
    }
}
