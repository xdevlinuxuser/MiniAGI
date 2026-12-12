//! Chart rendering tool.
//!
//! Generates inline SVG charts (bar, line, pie) from a small dataset so the
//! assistant can "display charts" directly in the terminal/chat output. No
//! external crates are required — SVG is produced by hand and can be saved to
//! a file or printed as text.

use serde_json::{json, Value};

use super::base::*;

/// Default width/height for generated charts.
const DEFAULT_WIDTH: u32 = 640;
const DEFAULT_HEIGHT: u32 = 360;

/// A single named data point.
#[derive(Clone, Debug)]
struct Point {
    label: String,
    value: f64,
}

fn parse_points(args: &Value) -> Result<Vec<Point>, String> {
    let items = array_arg(args, "data");
    if items.is_empty() {
        return Err("pass a non-empty `data` array of {label, value} objects".to_string());
    }
    let mut points = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let label = item
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or(&format!("{index}"))
            .to_string();
        let value = item
            .get("value")
            .and_then(|v| v.as_f64())
            .ok_or_else(|| format!("data[{index}] is missing a numeric `value`"))?;
        points.push(Point { label, value });
    }
    Ok(points)
}

fn u32_arg_default(args: &Value, key: &str, default: u32) -> u32 {
    args.get(key)
        .and_then(|v| v.as_u64())
        .map(|v| v.clamp(1, 4096) as u32)
        .unwrap_or(default)
}

fn color_arg(args: &Value, key: &str, default: &str) -> String {
    super::base::string_arg(args, key).unwrap_or_else(|| default.to_string())
}

fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if value.fract().abs() < 1e-10 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        let text = format!("{value:.2}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn svg_open(width: u32, height: u32, title: &str) -> String {
    format!(
        "<svg width=\"{width}\" height=\"{height}\" xmlns=\"http://www.w3.org/2000/svg\">\
         <rect width=\"{width}\" height=\"{height}\" fill=\"#ffffff\"/>\
         <text x=\"10\" y=\"22\" font-family=\"sans-serif\" font-size=\"14\" fill=\"#111\">{title}</text>\n",
        width = width,
        height = height,
        title = title,
    )
}

// ----------------------------------------------------------------- bar chart

fn render_bar(points: &[Point], width: u32, height: u32, color: &str, title: &str) -> String {
    let max = points.iter().map(|p| p.value).fold(0f64, f64::max).max(1.0);
    let bottom = height as f64 - 30.0;
    let left = 60.0;
    let right = width as f64 - 20.0;
    let bar_w = (right - left) / (points.len() as f64 * 1.6);
    let gap = bar_w * 0.6;

    let mut svg = svg_open(width, height, title);

    for (index, point) in points.iter().enumerate() {
        let x = left + index as f64 * (bar_w + gap);
        let h = (point.value / max) * (bottom - 40.0);
        let y = bottom - h;
        let cx = x + bar_w / 2.0;
        svg.push_str(&format!(
            "  <rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{bar_w:.1}\" height=\"{h:.1}\" fill=\"{color}\"/>\n\
             <text x=\"{cx:.1}\" y=\"{by:.1}\" font-family=\"sans-serif\" font-size=\"11\" fill=\"#111\" text-anchor=\"middle\">{label}</text>\n\
             <text x=\"{cx:.1}\" y=\"{ty:.1}\" font-family=\"sans-serif\" font-size=\"11\" fill=\"#111\" text-anchor=\"middle\">{value}</text>\n",
            x = x, y = y, bar_w = bar_w, h = h, color = color,
            cx = cx, by = bottom + 15.0, label = point.label,
            ty = y - 5.0, value = format_number(point.value),
        ));
    }

    svg.push_str("</svg>\n");
    svg
}

// ----------------------------------------------------------------- line chart

fn render_line(points: &[Point], width: u32, height: u32, color: &str, title: &str) -> String {
    let max = points.iter().map(|p| p.value).fold(0f64, f64::max).max(1.0);
    let min = points
        .iter()
        .map(|p| p.value)
        .fold(f64::INFINITY, f64::min)
        .min(0.0);
    let bottom = height as f64 - 30.0;
    let left = 50.0;
    let right = width as f64 - 20.0;
    let range = (max - min).max(1.0);
    let n = (points.len() as f64 - 1.0).max(1.0);

    let mut svg = svg_open(width, height, title);
    svg.push_str("  <polyline points=\"");

    for point in points.iter() {
        // handled below in the second loop; just collect points here
        let _ = point;
    }

    // build points string
    let mut pts = String::new();
    for (index, point) in points.iter().enumerate() {
        let x = left + index as f64 * (right - left) / n;
        let y = bottom - (point.value - min) / range * (bottom - 40.0);
        pts.push_str(&format!("{x:.1},{y:.1} "));
    }

    svg.push_str(&pts);
    svg.push_str(&format!(
        "\" fill=\"none\" stroke=\"{color}\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>\n",
        color = color,
    ));

    for (index, point) in points.iter().enumerate() {
        let x = left + index as f64 * (right - left) / n;
        let y = bottom - (point.value - min) / range * (bottom - 40.0);
        svg.push_str(&format!(
            "  <circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"3\" fill=\"{color}\"/>\n\
             <text x=\"{x:.1}\" y=\"{by:.1}\" font-family=\"sans-serif\" font-size=\"10\" fill=\"#111\" text-anchor=\"middle\">{label}</text>\n",
            x = x, y = y, color = color, by = bottom + 15.0, label = point.label,
        ));
    }

    svg.push_str("</svg>\n");
    svg
}

// ----------------------------------------------------------------- pie chart

fn render_pie(points: &[Point], width: u32, height: u32, colors: &[String], title: &str) -> String {
    let total: f64 = points.iter().map(|p| p.value).sum();
    let cx = width as f64 / 2.0;
    let cy = height as f64 / 2.0;
    let radius = (width.min(height) as f64 * 0.35).min(140.0);

    let mut svg = svg_open(width, height, title);

    if total <= 0.0 {
        svg.push_str("</svg>\n");
        return svg;
    }

    let mut start = 0.0;
    for (index, point) in points.iter().enumerate() {
        let slice = point.value / total;
        let end = start + slice * 360.0;
        let color = &colors[index % colors.len()];

        let large_arc = if slice > 0.5 { 1 } else { 0 };
        let x1 = cx + radius * start.to_radians().cos();
        let y1 = cy - radius * start.to_radians().sin();
        let x2 = cx + radius * end.to_radians().cos();
        let y2 = cy - radius * end.to_radians().sin();

        svg.push_str(&format!(
            "  <path d=\"M {cx:.1},{cy:.1} L {x1:.1},{y1:.1} A {radius:.1},{radius:.1} 0 {large_arc} 1 {x2:.1},{y2:.1} Z\" fill=\"{color}\"/>\n",
            cx = cx, cy = cy, x1 = x1, y1 = y1, radius = radius, large_arc = large_arc, x2 = x2, y2 = y2, color = color,
        ));

        // label at mid-angle outside the pie
        let mid = (start + end) / 2.0;
        let lx = cx + (radius + 25.0) * mid.to_radians().cos();
        let ly = cy - (radius + 25.0) * mid.to_radians().sin();
        svg.push_str(&format!(
            "  <text x=\"{lx:.1}\" y=\"{ly:.1}\" font-family=\"sans-serif\" font-size=\"11\" fill=\"#111\" text-anchor=\"middle\">{label} {value}</text>\n",
            lx = lx, ly = ly, label = point.label, value = format_number(point.value),
        ));

        start = end;
    }

    svg.push_str("</svg>\n");
    svg
}

pub struct ChartTool;

impl Tool for ChartTool {
    fn name(&self) -> &str {
        "chart"
    }

    fn description(&self) -> &str {
        "Render charts as SVG: bar, line, pie. Pass `data` as an array of {label, value} objects plus `type` (bar|line|pie), optional `width`/`height`, `color`, `title`, and `save` path. Output is SVG text you can save to a file or display inline."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "type": {"type": "string", "enum": ["bar", "line", "pie"], "description": "Chart type. Default bar."},
                "data": {"type": "array", "items": {}, "description": "Array of {label, value} objects."},
                "width": {"type": "integer", "description": "Canvas width in px. Default 640."},
                "height": {"type": "integer", "description": "Canvas height in px. Default 360."},
                "color": {"type": "string", "description": "Primary color (hex or name). Default #2563eb."},
                "title": {"type": "string", "description": "Chart title."},
                "save": {"type": "string", "description": "Optional path to write the SVG file."}
            },
            "required": ["data"],
            "additionalProperties": false
        })
    }

    fn run(&self, args: &Value, ctx: &ToolContext) -> ToolResult {
        let chart_type = string_arg(args, "type").unwrap_or_else(|| "bar".to_string());
        let points = match parse_points(args) {
            Ok(points) => points,
            Err(error) => return ToolResult::fail(format!("Error: {error}")),
        };
        let width = u32_arg_default(args, "width", DEFAULT_WIDTH);
        let height = u32_arg_default(args, "height", DEFAULT_HEIGHT);
        let color = color_arg(args, "color", "#2563eb");
        let title = string_arg(args, "title").unwrap_or_else(|| match chart_type.as_str() {
            "bar" => "Bar chart".to_string(),
            "line" => "Line chart".to_string(),
            _ => "Pie chart".to_string(),
        });

        let svg = match chart_type.as_str() {
            "bar" => render_bar(&points, width, height, &color, &title),
            "line" => render_line(&points, width, height, &color, &title),
            "pie" => {
                let colors = [
                    "#ef4444".to_string(),
                    "#f59e0b".to_string(),
                    "#10b981".to_string(),
                    "#3b82f6".to_string(),
                    "#8b5cf6".to_string(),
                    "#ec4899".to_string(),
                    "#06b6d4".to_string(),
                    "#84cc16".to_string(),
                ];
                render_pie(&points, width, height, &colors, &title)
            }
            other => {
                return ToolResult::fail(format!(
                    "Error: unknown chart type '{other}'. Use bar, line, or pie."
                ));
            }
        };

        if let Some(path) = string_arg(args, "save") {
            let path = crate::utils::resolve_path(&ctx.app.cwd(), &path);
            if let Err(error) = std::fs::write(&path, &svg) {
                return ToolResult::fail(format!(
                    "Error: cannot write {}: {error}",
                    path.display()
                ));
            }
            return ToolResult::ok(format!(
                "wrote {}x{} {} chart to {}",
                width,
                height,
                chart_type,
                path.display()
            ));
        }

        ToolResult::ok(svg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    use crate::app::App;
    use crate::config::Config;
    use crate::goals::GoalsStore;
    use crate::llm::MockProvider;
    use crate::memory::MemoryStore;
    use crate::permissions::PermissionManager;
    use crate::secrets::Secrets;
    use crate::session::SessionStore;
    use crate::skills::SkillStore;
    use crate::tools::ToolRegistry;

    fn ctx() -> ToolContext {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let work = temp.path().join("work");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();

        let config = Config::default();
        let secrets = Secrets::load(&home.join("SECRETS.md"));
        let permissions = Arc::new(PermissionManager::new("full", &home, None, secrets.clone()));
        let app = Arc::new(App::new(
            home.clone(),
            work.clone(),
            config,
            secrets,
            Arc::new(MemoryStore::new(&home)),
            Arc::new(SkillStore::new(&home)),
            Arc::new(GoalsStore::new(&home.join("GOALS.md"))),
            permissions,
            Arc::new(MockProvider::text("unused")),
            ToolRegistry::build(),
            SessionStore::new(&home),
        ));
        ToolContext::new(app, Arc::new(Mutex::new(Vec::new())))
    }

    #[test]
    fn renders_bar_chart() {
        let args = json!({
            "type": "bar",
            "data": [
                {"label": "a", "value": 10},
                {"label": "b", "value": 30},
                {"label": "c", "value": 20}
            ]
        });
        let result = ChartTool.run(&args, &ctx());
        assert!(result.ok);
        assert!(result.output.contains("<svg"));
        assert!(result.output.contains("Bar chart"));
    }

    #[test]
    fn renders_line_chart() {
        let args = json!({
            "type": "line",
            "data": [
                {"label": "a", "value": 5},
                {"label": "b", "value": 15},
                {"label": "c", "value": 10}
            ]
        });
        let result = ChartTool.run(&args, &ctx());
        assert!(result.ok);
        assert!(result.output.contains("polyline"));
    }

    #[test]
    fn renders_pie_chart() {
        let args = json!({
            "type": "pie",
            "data": [
                {"label": "a", "value": 1},
                {"label": "b", "value": 2},
                {"label": "c", "value": 3}
            ]
        });
        let result = ChartTool.run(&args, &ctx());
        assert!(result.ok);
        assert!(result.output.contains("path"));
    }

    #[test]
    fn rejects_empty_data() {
        let args = json!({"type": "bar", "data": []});
        let result = ChartTool.run(&args, &ctx());
        assert!(!result.ok);
    }

    #[test]
    fn rejects_missing_value() {
        let args = json!({"type": "bar", "data": [{"label": "a"}]});
        let result = ChartTool.run(&args, &ctx());
        assert!(!result.ok);
    }
}
