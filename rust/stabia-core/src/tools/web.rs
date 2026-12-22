//! Web search: Tavily when `TAVILY_API_KEY` is set, DuckDuckGo otherwise.

use std::time::Duration;

use serde_json::{json, Value};

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent("Stabia/0.1 (+https://github.com/francescopaolopassaro/Stabia)")
        .build()
        .map_err(|e| e.to_string())
}

/// Tags removed and the common entities put back.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in html.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&#x27;", "'").replace("&#39;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&").trim().to_string()
}

/// The address behind DuckDuckGo's redirect.
fn target(href: &str) -> String {
    let full = if href.starts_with("//") { format!("https:{href}") } else { href.replace("&amp;", "&") };
    reqwest::Url::parse(&full)
        .ok()
        .and_then(|u| u.query_pairs().find(|(k, _)| k == "uddg").map(|(_, v)| v.into_owned()))
        .unwrap_or(full)
}

fn parse(html: &str, count: usize) -> Vec<(String, String, String)> {
    html.split("class=\"result__a\"")
        .skip(1)
        .filter_map(|part| {
            let href = part.split("href=\"").nth(1)?.split('"').next()?;
            let title = plain(part.split_once('>')?.1.split("</a>").next()?);
            let snippet = part
                .split("class=\"result__snippet\"")
                .nth(1)
                .and_then(|s| s.split_once('>'))
                .map(|(_, s)| plain(s.split("</a>").next().unwrap_or_default()))
                .unwrap_or_default();
            Some((title, target(href), snippet))
        })
        .take(count)
        .collect()
}

fn show(found: &[(String, String, String)]) -> String {
    if found.is_empty() {
        return "no results".into();
    }
    found.iter().enumerate().map(|(i, (t, u, s))| format!("{}. {t}\n   {u}\n   {s}", i + 1)).collect::<Vec<_>>().join("\n")
}

pub async fn search(query: &str, count: usize) -> Result<String, String> {
    if query.trim().is_empty() {
        return Err("query is required".into());
    }
    if let Ok(key) = std::env::var("TAVILY_API_KEY") {
        let answer: Value = http()?
            .post("https://api.tavily.com/search")
            .bearer_auth(key)
            .json(&json!({"query": query, "max_results": count, "search_depth": "basic"}))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let found: Vec<_> = answer["results"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| (text(&r["title"]), text(&r["url"]), text(&r["content"]).chars().take(300).collect()))
            .collect();
        return Ok(show(&found));
    }
    let url = reqwest::Url::parse_with_params("https://html.duckduckgo.com/html/", [("q", query)]).map_err(|e| e.to_string())?;
    let response = http()?.get(url).send().await.map_err(|e| e.to_string())?;
    let status = response.status();
    let page = response.text().await.map_err(|e| e.to_string())?;
    let found = parse(&page, count);
    if found.is_empty() && (status.as_u16() == 202 || page.contains("anomaly")) {
        return Err("DuckDuckGo asked for a human check: try later, or set TAVILY_API_KEY".into());
    }
    Ok(show(&found))
}

#[cfg(test)]
mod tests {
    #[test]
    fn results_are_read_from_the_page() {
        let page = r#"<a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa&amp;rut=x">An &amp; title</a>
            <a class="result__snippet" href="x">A <b>bold</b> snippet</a>"#;
        let found = super::parse(page, 5);
        assert_eq!(found, [("An & title".into(), "https://example.com/a".into(), "A bold snippet".into())]);
    }
}
