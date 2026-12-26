use crate::models::ScrapeResponse;
use crate::net_guard::{self, IpPolicy};
use scraper::{Html, Selector};
use std::time::Duration;

const SOCIAL_UA: &str = "facebookexternalhit/1.1 (+http://www.facebook.com/externalhit_uatext.php)";
const WHATSAPP_UA: &str = "WhatsApp/2.21.4.13 A";
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36";

fn is_challenge_page(html: &str) -> bool {
    html.is_empty()
        || html.contains("account-verification")
        || html.contains("cf-browser-verification")
        || html.contains("cf-challenge")
        || html.contains("Continuando para a loja")
        || html.contains("pow_nonce")
        || html.contains("solvePow")
}

pub async fn scrape_product_url(target_url: &str) -> Result<ScrapeResponse, String> {
    scrape_with_policy(target_url, net_guard::is_public_ip).await
}

async fn scrape_with_policy(target_url: &str, policy: IpPolicy) -> Result<ScrapeResponse, String> {
    // Refuse forbidden addresses up front, before any request is attempted
    let parsed_url =
        reqwest::Url::parse(target_url.trim()).map_err(|_| "Link inválido.".to_string())?;
    net_guard::check_url(&parsed_url, policy)?;
    let target_url = parsed_url.as_str();

    // 1. First attempt: Use WhatsApp crawler UA (bypasses CloudFront, wBuy, e-commerces)
    let mut html_content = fetch_html(target_url, WHATSAPP_UA, policy).await.unwrap_or_default();

    // 2. If WhatsApp failed or got challenge, try Facebook externalhit (Mercado Livre, Amazon)
    if is_challenge_page(&html_content) {
        if let Ok(social_html) = fetch_html(target_url, SOCIAL_UA, policy).await {
            if !is_challenge_page(&social_html) {
                html_content = social_html;
            }
        }
    }

    // 3. If still empty or challenged, fallback to full Desktop Chrome UA
    if is_challenge_page(&html_content) {
        if let Ok(browser_html) = fetch_html(target_url, BROWSER_UA, policy).await {
            if !browser_html.is_empty() {
                html_content = browser_html;
            }
        }
    }

    if html_content.is_empty() {
        return Err("Não foi possível carregar o conteúdo da página do produto.".to_string());
    }

    let document = Html::parse_document(&html_content);

    let mut title = String::new();
    let mut image_url = String::new();
    let mut price: f64 = 0.0;
    let mut description = String::new();

    // Helper to query meta tag by property or name
    let get_meta = |doc: &Html, prop_attr: &str, prop_val: &str| -> Option<String> {
        let sel_str = format!("meta[{}='{}']", prop_attr, prop_val);
        if let Ok(sel) = Selector::parse(&sel_str) {
            for el in doc.select(&sel) {
                if let Some(content) = el.value().attr("content") {
                    let c = content.trim();
                    if !c.is_empty() {
                        return Some(c.to_string());
                    }
                }
            }
        }
        None
    };

    // Helper to query meta tag regardless of whether it uses 'property' or 'name'
    let get_meta_any = |doc: &Html, name_or_prop: &str| -> Option<String> {
        get_meta(doc, "property", name_or_prop)
            .or_else(|| get_meta(doc, "name", name_or_prop))
            .or_else(|| get_meta(doc, "itemprop", name_or_prop))
            .or_else(|| get_meta(doc, "itemProp", name_or_prop))
    };

    // --- 1. TITLE ---
    if let Some(t) = get_meta_any(&document, "og:title") {
        title = t;
    } else if let Some(t) = get_meta_any(&document, "twitter:title") {
        title = t;
    } else if let Some(t) = get_meta_any(&document, "title") {
        title = t;
    } else if let Ok(sel) = Selector::parse("title") {
        if let Some(el) = document.select(&sel).next() {
            title = el.text().collect::<Vec<_>>().join(" ").trim().to_string();
        }
    }

    // --- 2. IMAGE ---
    if let Some(img) = get_meta_any(&document, "og:image") {
        image_url = img;
    } else if let Some(img) = get_meta_any(&document, "og:image:secure_url") {
        image_url = img;
    } else if let Some(img) = get_meta_any(&document, "twitter:image") {
        image_url = img;
    } else if let Some(img) = get_meta_any(&document, "twitter:image:src") {
        image_url = img;
    } else if let Some(img) = get_meta_any(&document, "image") {
        image_url = img;
    } else if let Ok(sel) = Selector::parse("link[rel='image_src']") {
        if let Some(el) = document.select(&sel).next() {
            if let Some(href) = el.value().attr("href") {
                image_url = href.to_string();
            }
        }
    }

    // --- 3. DESCRIPTION ---
    if let Some(desc) = get_meta_any(&document, "og:description") {
        description = desc;
    } else if let Some(desc) = get_meta_any(&document, "twitter:description") {
        description = desc;
    } else if let Some(desc) = get_meta_any(&document, "description") {
        description = desc;
    }

    let site_name = get_meta_any(&document, "og:site_name")
        .or_else(|| get_meta_any(&document, "application-name"))
        .unwrap_or_default();

    // --- 4. PRICE FROM META TAGS ---
    let raw_price = get_meta_any(&document, "product:price:amount")
        .or_else(|| get_meta_any(&document, "og:price:amount"))
        .or_else(|| get_meta_any(&document, "price"))
        .or_else(|| get_meta(&document, "itemprop", "price"))
        .or_else(|| get_meta(&document, "itemProp", "price"));

    if let Some(p_str) = raw_price {
        if let Some(val) = parse_price_str(&p_str) {
            price = val;
        }
    }

    // --- 5. JSON-LD FALLBACK (Schema.org) ---
    if image_url.is_empty() || price == 0.0 {
        if let Ok(ld_sel) = Selector::parse("script[type='application/ld+json']") {
            for script_el in document.select(&ld_sel) {
                let text = script_el.text().collect::<Vec<_>>().join("");
                if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&text) {
                    // JSON-LD can be a single object or an array or @graph
                    extract_from_json_ld(&json_val, &mut image_url, &mut price);
                    if !image_url.is_empty() && price > 0.0 {
                        break;
                    }
                }
            }
        }
    }

    // --- 6. REGEX PRICE FALLBACK ---
    // Mercado Livre puts price at the end of og:title like "... - R$ 282"
    if price == 0.0 {
        if let Some(extracted_price) = extract_price_from_text(&title) {
            price = extracted_price;
        } else if let Some(extracted_price) = extract_price_from_text(&description) {
            price = extracted_price;
        }
    }

    // --- 7. CLEAN UP TITLE ---
    // If title has "- R$ 282" at the end, clean it up for a cleaner display
    if let Some(pos) = title.rfind(" - R$") {
        title = title[..pos].trim().to_string();
    } else if let Some(pos) = title.rfind(" | ") {
        // e.g. "Product Title | Mercado Livre"
        let candidate = title[..pos].trim();
        if !candidate.is_empty() {
            title = candidate.to_string();
        }
    }

    // --- 8. RESOLVE RELATIVE IMAGE URL ---
    if !image_url.is_empty() && image_url.starts_with('/') {
        if let Ok(base) = reqwest::Url::parse(target_url) {
            if let Ok(joined) = base.join(&image_url) {
                image_url = joined.to_string();
            }
        }
    }

    let logo_url = reqwest::Url::parse(target_url)
        .ok()
        .and_then(|base| find_logo(&document, &base))
        .unwrap_or_default();

    Ok(ScrapeResponse {
        title,
        image_url,
        price,
        description,
        site_name,
        logo_url,
    })
}

/// Finds the store logo: structured data first, then the logo shown on the page,
/// then the site icon.
fn find_logo(doc: &Html, base: &reqwest::Url) -> Option<String> {
    let resolve = |raw: &str| -> Option<String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let url = base.join(raw).ok()?;
        matches!(url.scheme(), "http" | "https").then(|| url.to_string())
    };
    let select = |css: &str| {
        let selector = Selector::parse(css).expect("static selector");
        doc.select(&selector).collect::<Vec<_>>()
    };

    let from_json_ld = select("script[type='application/ld+json']")
        .into_iter()
        .filter_map(|el| serde_json::from_str(&el.text().collect::<String>()).ok())
        .find_map(|json| json_ld_logo(&json).and_then(|logo| resolve(&logo)));

    from_json_ld
        .or_else(|| {
            // First match in document order, which is normally the page header
            select(
                "img[class*='logo' i], img[id*='logo' i], img[alt*='logo' i], img[src*='logo' i], \
                 [class*='logo' i] img, [id*='logo' i] img, \
                 [class*='logo' i][style*='url('], [id*='logo' i][style*='url(']",
            )
            .into_iter()
            .find_map(|el| {
                let el = el.value();
                // Lazy-loaded images keep the real address in data-src
                ["data-src", "src"]
                    .into_iter()
                    .filter_map(|attr| el.attr(attr))
                    .chain(el.attr("style").and_then(css_url))
                    .find_map(resolve)
            })
        })
        .or_else(|| {
            ["link[rel~='apple-touch-icon' i]", "link[rel~='icon' i]"]
                .into_iter()
                .flat_map(select)
                .find_map(|el| el.value().attr("href").and_then(resolve))
        })
}

/// Extracts the address from an inline style such as `background-image:url('x')`.
fn css_url(style: &str) -> Option<&str> {
    let rest = &style[style.find("url(")? + 4..];
    Some(rest[..rest.find(')')?].trim().trim_matches(['"', '\'']))
}

fn json_ld_logo(val: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    match val {
        Value::Array(items) => items.iter().find_map(json_ld_logo),
        Value::Object(map) => map
            .get("logo")
            .and_then(|logo| logo.as_str().or_else(|| logo.get("url")?.as_str()))
            .map(str::to_string)
            .or_else(|| map.get("publisher").and_then(json_ld_logo))
            .or_else(|| map.get("@graph").and_then(json_ld_logo)),
        _ => None,
    }
}

async fn fetch_html(
    target_url: &str,
    user_agent: &str,
    policy: IpPolicy,
) -> Result<String, String> {
    let client = net_guard::guarded_client_builder(policy)
        .timeout(Duration::from_secs(12))
        .user_agent(user_agent)
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get(target_url)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        )
        .header("Accept-Language", "pt-BR,pt;q=0.9,en-US;q=0.8,en;q=0.7")
        .header("Cache-Control", "no-cache")
        .send()
        .await
        .map_err(|e| format!("Erro na requisição: {}", e))?;

    // Check if redirect ended up in verification challenge
    let final_url = resp.url().as_str();
    if final_url.contains("account-verification")
        || final_url.contains("gz/login")
        || final_url.contains("cf-challenge")
    {
        return Err("Redirecionado para verificação anti-bot".to_string());
    }

    if !resp.status().is_success() {
        return Err(format!("Status HTTP {}", resp.status()));
    }

    let text = resp
        .text()
        .await
        .map_err(|e| format!("Erro ao ler HTML: {}", e))?;

    Ok(text)
}

fn parse_price_str(raw: &str) -> Option<f64> {
    // Examples: "282", "282.00", "1.299,50", "R$ 1.450,00", "299,90"
    let cleaned = raw
        .replace("R$", "")
        .replace("BRL", "")
        .replace("$", "")
        .replace("&nbsp;", "")
        .replace('\u{00A0}', "")
        .trim()
        .to_string();

    if cleaned.is_empty() {
        return None;
    }

    // Both '.' and ',' present -> "1.299,50" -> remove dot, replace comma with dot
    if cleaned.contains('.') && cleaned.contains(',') {
        let normalized = cleaned.replace('.', "").replace(',', ".");
        return normalized.parse::<f64>().ok();
    }

    // Only ',' present -> "299,50" -> "299.50"
    if cleaned.contains(',') {
        let normalized = cleaned.replace(',', ".");
        return normalized.parse::<f64>().ok();
    }

    // Only digits or simple float "282" or "282.00"
    cleaned.parse::<f64>().ok()
}

fn extract_price_from_text(text: &str) -> Option<f64> {
    // Search for pattern like R$ 282 or R$ 1.250,50
    if let Some(pos) = text.find("R$") {
        let slice = &text[pos + 2..];
        let mut num_str = String::new();
        for ch in slice.trim_start().chars() {
            if ch.is_ascii_digit() || ch == '.' || ch == ',' {
                num_str.push(ch);
            } else {
                break;
            }
        }
        if !num_str.is_empty() {
            return parse_price_str(&num_str);
        }
    }
    None
}

fn extract_from_json_ld(val: &serde_json::Value, image_url: &mut String, price: &mut f64) {
    match val {
        serde_json::Value::Object(map) => {
            // Check image
            if image_url.is_empty() {
                if let Some(serde_json::Value::String(img)) = map.get("image") {
                    *image_url = img.clone();
                } else if let Some(serde_json::Value::Array(arr)) = map.get("image") {
                    if let Some(serde_json::Value::String(first_img)) = arr.first() {
                        *image_url = first_img.clone();
                    }
                }
            }

            // Check offers -> price
            if *price == 0.0 {
                if let Some(offers) = map.get("offers") {
                    match offers {
                        serde_json::Value::Object(offer_map) => {
                            if let Some(p) = offer_map.get("price") {
                                if let Some(n) = p.as_f64() {
                                    *price = n;
                                } else if let Some(s) = p.as_str() {
                                    if let Some(val) = parse_price_str(s) {
                                        *price = val;
                                    }
                                }
                            }
                        }
                        serde_json::Value::Array(offers_arr) => {
                            if let Some(serde_json::Value::Object(first_offer)) = offers_arr.first() {
                                if let Some(p) = first_offer.get("price") {
                                    if let Some(n) = p.as_f64() {
                                        *price = n;
                                    } else if let Some(s) = p.as_str() {
                                        if let Some(val) = parse_price_str(s) {
                                            *price = val;
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }

            // Recurse into @graph or nested items
            if let Some(graph) = map.get("@graph") {
                extract_from_json_ld(graph, image_url, price);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                extract_from_json_ld(item, image_url, price);
                if !image_url.is_empty() && *price > 0.0 {
                    break;
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::{header, HeaderMap},
        response::{Html as HtmlResponse, Redirect},
        routing::get,
        Router,
    };
    use std::net::{IpAddr, SocketAddr};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    const CHALLENGE_PAGE: &str = "<html><body>account-verification</body></html>";

    const MERCADO_LIVRE_PAGE: &str = r#"<!DOCTYPE html>
<html lang="pt-BR">
<head>
  <title>Relógio Casio Masculino Calculadora Dbc-32-1adf Preto | Mercado Livre</title>
  <meta property="og:title" content="Relógio Casio Masculino Calculadora Dbc-32-1adf Preto - R$ 1.282,50">
  <meta property="og:image" content="https://http2.mlstatic.com/relogio-casio.jpg">
  <meta property="og:description" content="Relógio com calculadora">
</head>
<body></body>
</html>"#;

    const JSON_LD_PAGE: &str = r#"<!DOCTYPE html>
<html>
<head>
  <title>Caneca Azul | Loja Exemplo</title>
  <script type="application/ld+json">
    {"@graph": [{"@type": "Product", "image": ["/img/caneca.jpg"], "offers": {"price": "49,90"}}]}
  </script>
</head>
<body></body>
</html>"#;

    fn logo_of(html: &str) -> Option<String> {
        let base = reqwest::Url::parse("https://loja.example.com/").unwrap();
        find_logo(&Html::parse_document(html), &base)
    }

    #[test]
    fn finds_store_logo() {
        let icon = r#"<link rel="shortcut icon" href="/favicon.ico">"#;
        let touch = r#"<link rel="apple-touch-icon" href="/touch.png">"#;
        let json_ld = r#"<script type="application/ld+json">
            {"@graph": [{"@type": "Organization", "logo": {"url": "/ld.png"}}]}</script>"#;
        for (html, expected) in [
            // Same markup as wBuy stores: the logo is a CSS background
            (
                format!(r#"{icon}<div class="logoheader"><a class="btLogonav" style="background-image:url(https://cdn.example.com/logo.jpeg);"></a></div>"#),
                Some("https://cdn.example.com/logo.jpeg"),
            ),
            (
                format!(r#"{icon}<a class="Logo"><img src="data:image/gif;base64,R0" data-src="/img/marca.png"></a>"#),
                Some("https://loja.example.com/img/marca.png"),
            ),
            (
                format!(r#"{icon}{json_ld}<img class="logo" src="/img.png">"#),
                Some("https://loja.example.com/ld.png"),
            ),
            (format!("{icon}{touch}"), Some("https://loja.example.com/touch.png")),
            (icon.to_string(), Some("https://loja.example.com/favicon.ico")),
            (r#"<img src="/produto.jpg">"#.to_string(), None),
        ] {
            assert_eq!(logo_of(&html).as_deref(), expected, "{html}");
        }
    }

    #[tokio::test]
    async fn test_scrape_mercadolivre() {
        // Like Mercado Livre, only the Facebook crawler gets the product page.
        let app = Router::new().route(
            "/produto",
            get(|headers: HeaderMap| async move {
                let is_facebook = headers
                    .get(header::USER_AGENT)
                    .is_some_and(|ua| ua.as_bytes() == SOCIAL_UA.as_bytes());
                HtmlResponse(if is_facebook { MERCADO_LIVRE_PAGE } else { CHALLENGE_PAGE })
            }),
        );
        let base = format!("http://{}", serve([127, 0, 0, 1], app).await);

        let data = scrape_with_policy(&format!("{}/produto", base), only_localhost_1).await.unwrap();

        assert_eq!(data.title, "Relógio Casio Masculino Calculadora Dbc-32-1adf Preto");
        assert_eq!(data.image_url, "https://http2.mlstatic.com/relogio-casio.jpg");
        assert_eq!(data.description, "Relógio com calculadora");
        assert_eq!(data.price, 1282.5);
    }

    #[tokio::test]
    async fn test_scrape_json_ld_with_relative_image() {
        let app = Router::new().route("/caneca", get(|| async { HtmlResponse(JSON_LD_PAGE) }));
        let base = format!("http://{}", serve([127, 0, 0, 1], app).await);

        let data = scrape_with_policy(&format!("{}/caneca", base), only_localhost_1).await.unwrap();

        assert_eq!(data.title, "Caneca Azul");
        assert_eq!(data.image_url, format!("{}/img/caneca.jpg", base));
        assert_eq!(data.price, 49.9);
    }

    #[tokio::test]
    async fn test_scrape_fails_when_page_is_unavailable() {
        let base = format!("http://{}", serve([127, 0, 0, 1], Router::new()).await);

        assert!(scrape_with_policy(&format!("{}/inexistente", base), only_localhost_1).await.is_err());
    }

    #[test]
    fn test_parse_price_str() {
        assert_eq!(parse_price_str("282"), Some(282.0));
        assert_eq!(parse_price_str("282.00"), Some(282.0));
        assert_eq!(parse_price_str("299,90"), Some(299.9));
        assert_eq!(parse_price_str("R$ 1.450,00"), Some(1450.0));
        assert_eq!(parse_price_str(""), None);
        assert_eq!(parse_price_str("indisponível"), None);
    }

    // The tests below use throwaway servers on loopback, so they run offline.
    // This policy treats 127.0.0.1 as "public" and everything else as internal.
    fn only_localhost_1(ip: IpAddr) -> bool {
        ip == IpAddr::from([127, 0, 0, 1])
    }

    async fn serve(ip: [u8; 4], app: Router) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind(SocketAddr::from((ip, 0)))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    }

    fn product_page() -> Router {
        Router::new().route(
            "/produto",
            get(|| async {
                HtmlResponse(
                    r#"<html><head>
                    <meta property="og:title" content="Relógio Casio - R$ 282">
                    <meta property="og:image" content="/foto.jpg">
                    <meta property="product:price:amount" content="1.299,50">
                    </head></html>"#,
                )
            }),
        )
    }

    /// Server that counts every request it receives.
    async fn serve_counted(ip: [u8; 4]) -> (SocketAddr, Arc<AtomicUsize>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let app = Router::new().fallback(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            async { HtmlResponse("<title>segredo interno</title>") }
        });
        (serve(ip, app).await, hits)
    }

    fn redirect_to(location: String) -> Router {
        Router::new().route(
            "/ir",
            get(move || async move { Redirect::temporary(&location) }),
        )
    }

    #[tokio::test]
    async fn reads_product_page_through_redirect() {
        let shop = serve([127, 0, 0, 1], product_page()).await;
        let short = serve([127, 0, 0, 1], redirect_to(format!("http://{shop}/produto"))).await;

        for url in [format!("http://{shop}/produto"), format!("http://{short}/ir")] {
            let data = scrape_with_policy(&url, only_localhost_1).await.unwrap();
            assert_eq!(data.title, "Relógio Casio");
            assert_eq!(data.price, 1299.5);
            assert!(data.image_url.ends_with("/foto.jpg"));
        }
    }

    #[tokio::test]
    async fn reads_product_page_by_hostname() {
        // Goes through the guarded resolver with an address the policy allows
        let shop = serve([127, 0, 0, 1], product_page()).await;
        let url = format!("http://localhost:{}/produto", shop.port());
        let data = scrape_with_policy(&url, only_localhost_1).await.unwrap();
        assert_eq!(data.title, "Relógio Casio");
    }

    #[tokio::test]
    async fn refuses_internal_address_without_connecting() {
        let (internal, hits) = serve_counted([127, 0, 0, 1]).await;
        let url = format!("http://{internal}/");
        assert!(scrape_product_url(&url).await.is_err());
        // A hostname passes the up-front check; the resolver must refuse it
        let by_name = format!("http://localhost:{}/", internal.port());
        assert!(scrape_product_url(&by_name).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn refuses_redirect_to_internal_address() {
        let (internal, hits) = serve_counted([127, 0, 0, 2]).await;
        let shop = serve([127, 0, 0, 1], redirect_to(format!("http://{internal}/"))).await;
        let result = scrape_with_policy(&format!("http://{shop}/ir"), only_localhost_1).await;
        assert!(result.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn refuses_redirect_to_hostname_resolving_to_internal_address() {
        // First hop is allowed as a literal; the second is a hostname whose
        // resolved address the policy rejects
        fn only_first_hop(ip: IpAddr) -> bool {
            ip == IpAddr::from([127, 0, 0, 3])
        }
        let (internal, hits) = serve_counted([127, 0, 0, 1]).await;
        let location = format!("http://localhost:{}/", internal.port());
        let shop = serve([127, 0, 0, 3], redirect_to(location)).await;
        let result = scrape_with_policy(&format!("http://{shop}/ir"), only_first_hop).await;
        assert!(result.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }
}
