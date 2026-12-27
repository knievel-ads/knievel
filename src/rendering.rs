#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("building liquid parser")]
    Parser(#[source] liquid::Error),
    #[error("building liquid globals")]
    Globals(#[source] liquid::Error),
    #[error("parsing liquid template")]
    Parse(#[source] liquid::Error),
    #[error("rendering liquid template")]
    Render(#[source] liquid::Error),
    #[error("rendered creative exceeds {max} bytes ({rendered} rendered)")]
    TooLarge { max: usize, rendered: usize },
}

pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy)]
pub struct RenderCtx<'a> {
    pub ad_id: i64,
    pub click_url: &'a str,
    pub impression_url: &'a str,
    pub placement_id: &'a str,
    pub snapshot_version: i64,
}

// The standard library without partials, so a template can't include a file.
pub fn parser() -> Result<liquid::Parser, RenderError> {
    liquid::ParserBuilder::with_stdlib()
        .build()
        .map_err(RenderError::Parser)
}

pub fn render_templated(
    source: &str,
    values: &serde_json::Value,
    ctx: RenderCtx<'_>,
) -> Result<String, RenderError> {
    let globals = liquid::to_object(&serde_json::json!({
        "values": values,
        "ad": {
            "id": ctx.ad_id,
            "click_url": ctx.click_url,
            "impression_url": ctx.impression_url,
        },
        "placement": { "id": ctx.placement_id },
        "decision": { "snapshot_version": ctx.snapshot_version },
    }))
    .map_err(RenderError::Globals)?;

    let template = parser()?.parse(source).map_err(RenderError::Parse)?;
    let out = template.render(&globals).map_err(RenderError::Render)?;

    if out.len() > MAX_OUTPUT_BYTES {
        return Err(RenderError::TooLarge {
            max: MAX_OUTPUT_BYTES,
            rendered: out.len(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> RenderCtx<'static> {
        RenderCtx {
            ad_id: 7,
            click_url: "/e/c/signed",
            impression_url: "/e/i/signed",
            placement_id: "main",
            snapshot_version: 3,
        }
    }

    #[test]
    fn renders_values_and_injected_context() {
        let src = r#"<a href="{{ ad.click_url }}" data-imp="{{ ad.impression_url }}">{{ values.title }}</a>"#;
        let values = serde_json::json!({ "title": "Buy now" });
        let out = render_templated(src, &values, ctx()).unwrap();
        assert_eq!(
            out,
            r#"<a href="/e/c/signed" data-imp="/e/i/signed">Buy now</a>"#
        );
    }

    #[test]
    fn undefined_value_surfaces_as_error() {
        assert!(render_templated("[{{ values.missing }}]", &serde_json::json!({}), ctx()).is_err());
    }

    #[test]
    fn parse_error_is_surfaced() {
        assert!(render_templated("{% if %}", &serde_json::json!({}), ctx()).is_err());
    }

    #[test]
    fn output_over_cap_errors() {
        let src = "{% for i in (1..200000) %}xxxx{% endfor %}";
        let err = render_templated(src, &serde_json::json!({}), ctx());
        assert!(err.is_err(), "expected output-cap error");
    }
}
