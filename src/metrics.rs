use std::collections::HashMap;
use std::sync::Mutex;

/// Hand-rolled Prometheus metrics (replaces `metrics-exporter-prometheus`):
/// per (method, status) request counters and cumulative durations, rendered in
/// the Prometheus text exposition format on `127.0.0.1:9000/metrics`.
/// See docs/DECISIONS.md D-012.
#[derive(Default)]
pub struct RequestMetrics {
    entries: Mutex<HashMap<(String, String), Entry>>,
    /// Cumulative failed `/admin/*` authorization attempts (D-015).
    auth_failures: Mutex<u64>,
}

#[derive(Default)]
struct Entry {
    count: u64,
    total_secs: f64,
}

impl RequestMetrics {
    pub fn record(&self, method: &str, status: &str, elapsed_secs: f64) {
        let mut entries = self.entries.lock().unwrap();
        let entry = entries
            .entry((method.to_owned(), status.to_owned()))
            .or_default();
        entry.count += 1;
        entry.total_secs += elapsed_secs;
    }

    /// Record a failed `/admin/*` authorization attempt (D-015).
    pub fn record_auth_failure(&self) {
        *self.auth_failures.lock().unwrap() += 1;
    }

    /// Renders the metrics in the Prometheus text exposition format.
    pub fn render(&self) -> String {
        let entries = self.entries.lock().unwrap();
        let mut lines = vec![
            String::from("# HELP http_requests_total Total number of HTTP requests."),
            String::from("# TYPE http_requests_total counter"),
        ];
        let mut keys: Vec<_> = entries.keys().collect();
        keys.sort();
        for key in &keys {
            let entry = &entries[*key];
            lines.push(format!(
                "http_requests_total{{method=\"{}\",status=\"{}\"}} {}",
                key.0, key.1, entry.count
            ));
        }
        lines.push(String::from(
            "# HELP http_requests_duration_seconds_sum Cumulative time spent serving HTTP requests.",
        ));
        lines.push(String::from(
            "# TYPE http_requests_duration_seconds_sum counter",
        ));
        for key in &keys {
            let entry = &entries[*key];
            lines.push(format!(
                "http_requests_duration_seconds_sum{{method=\"{}\",status=\"{}\"}} {:.6}",
                key.0, key.1, entry.total_secs
            ));
        }
        lines.push(String::from(
            "# HELP auth_failures_total Total number of failed /admin/* authorization attempts.",
        ));
        lines.push(String::from("# TYPE auth_failures_total counter"));
        let auth_failures = *self.auth_failures.lock().unwrap();
        lines.push(format!("auth_failures_total {}", auth_failures));
        lines.push(String::new());
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_is_sorted_and_well_formed() {
        let metrics = RequestMetrics::default();
        metrics.record("POST", "200", 0.5);
        metrics.record("GET", "200", 0.1);
        metrics.record("GET", "401", 0.01);

        let rendered = metrics.render();
        let total_lines: Vec<&str> = rendered
            .lines()
            .filter(|line| line.starts_with("http_requests_total{"))
            .collect();
        assert_eq!(total_lines.len(), 3);
        // Sorted by (method, status): GET before POST, 200 before 401
        assert_eq!(
            total_lines[0],
            "http_requests_total{method=\"GET\",status=\"200\"} 1"
        );
        assert_eq!(
            total_lines[1],
            "http_requests_total{method=\"GET\",status=\"401\"} 1"
        );
        assert_eq!(
            total_lines[2],
            "http_requests_total{method=\"POST\",status=\"200\"} 1"
        );
        assert!(rendered.contains(
            "http_requests_duration_seconds_sum{method=\"POST\",status=\"200\"} 0.500000"
        ));
        assert!(rendered.ends_with('\n'));
    }

    #[test]
    fn empty_metrics_renders_headers_only() {
        let rendered = RequestMetrics::default().render();
        assert!(rendered.starts_with("# HELP http_requests_total"));
        assert!(!rendered.contains("http_requests_total{"));
        assert!(rendered.contains("auth_failures_total 0"));
    }

    #[test]
    fn auth_failures_counter_is_rendered() {
        let metrics = RequestMetrics::default();
        metrics.record_auth_failure();
        metrics.record_auth_failure();
        let rendered = metrics.render();
        assert!(rendered.contains("auth_failures_total 2"));
    }
}
