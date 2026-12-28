//! Only deliberately published browser assets may reach a static file server.
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use std::{fs::Metadata, path::PathBuf, sync::Arc, time::UNIX_EPOCH};
use tower_http::services::ServeDir;

#[derive(Clone, Copy)]
pub enum Kind {
    Control,
    Runtime,
    Sdk,
}

struct Assets {
    root: PathBuf,
    kind: Kind,
}

pub fn router(root: impl Into<PathBuf>, kind: Kind) -> Router {
    let root = root.into();
    let mut files = ServeDir::new(&root);
    // The engine has a fixed time to download these, so slow connections get
    // the `.gz` copies written by scripts/vendor.mjs. Only the original name is
    // public; asking for the `.gz` path is still refused.
    if matches!(kind, Kind::Runtime) {
        files = files.precompressed_gzip();
    }
    Router::new()
        .fallback_service(files)
        .layer(middleware::from_fn_with_state(
            Arc::new(Assets { root, kind }),
            guard,
        ))
}

fn public_path(kind: Kind, path: &str) -> Option<&str> {
    // Match the raw URI before ServeDir decodes it. No encoded aliases, traversal,
    // backslashes, hidden files, directory indexes, or backup suffixes are public.
    let file = match path {
        "/" => "index.html",
        _ => path.strip_prefix('/')?,
    };
    let allowed = match kind {
        Kind::Control => {
            matches!(
                file,
                "index.html"
                    | "minimal.html"
                    | "app.js"
                    | "allowance.js"
                    | "base.css"
                    | "style.css"
                    | "country-order.js"
                    | "country-orbits.js"
                    | "country-marquee.js"
                    | "country-picker.js"
                    | "page-loading.js"
                    | "shifter-reveal.js"
                    | "assets/favicon.svg"
                    | "assets/shifter-logo.svg"
                    | "assets/geist-latin.woff2"
                    | "assets/geist-OFL.txt"
            ) || file
                .strip_prefix("assets/flags/")
                .and_then(|s| s.strip_suffix(".svg"))
                .is_some_and(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_lowercase()))
        }
        Kind::Runtime => matches!(
            file,
            "index.html"
                | "runtime.js"
                | "runtime-data.js"
                | "lifecycle.js"
                | "baremux-compat.js"
                | "baremux-worker.js"
                | "public-suffix-list.dat"
                | "bridge.js"
                | "sw.js"
                | "transport-compat.js"
                | "reset.html"
                | "reset.js"
                | "vendor/scram/scramjet.all.js"
                | "vendor/scram/scramjet.sync.js"
                | "vendor/scram/scramjet.wasm.wasm"
                | "vendor/baremux/index.js"
                | "vendor/baremux/index.mjs"
                | "vendor/baremux/worker.js"
                | "vendor/libcurl/index.mjs"
        ),
        Kind::Sdk => {
            file == "v1/shifter-web-proxy.js"
                || file
                    .strip_prefix("releases/")
                    .and_then(|s| s.split_once('/'))
                    .is_some_and(|(version, asset)| {
                        let parts: Vec<_> = version.split('.').collect();
                        parts.len() == 3
                            && parts
                                .iter()
                                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                            && matches!(asset, "client.js" | "captcha.js" | "manifest.json")
                    })
        }
    };
    allowed.then_some(file)
}

/// The large engine downloads. Browsers may keep them, but must ask whether they
/// changed before every use.
fn revalidated(path: &str) -> bool {
    path == "/public-suffix-list.dat" || path.starts_with("/vendor/")
}

pub fn cache_policy(path: &str, status: StatusCode) -> &'static str {
    // A 304 updates the stored copy's headers, so it needs the file's own policy.
    if !status.is_success() && status != StatusCode::NOT_MODIFIED {
        "no-store"
    } else if path.starts_with("/sdk/releases/") {
        "public, max-age=31536000, immutable"
    } else if path.starts_with("/sdk/v1/") || revalidated(path) {
        "public, no-cache"
    } else {
        "no-store"
    }
}

/// Dates alone cannot tell a rollback: the older image has older files, which
/// `If-Modified-Since` reports as unchanged. The tag matches one exact version.
fn entity_tag(meta: &Metadata) -> Option<HeaderValue> {
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    HeaderValue::from_str(&format!("W/\"{:x}-{:x}\"", meta.len(), modified.as_nanos())).ok()
}

fn has_current_copy(headers: &HeaderMap, tag: &HeaderValue) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().as_bytes() == tag.as_bytes())
}

async fn send_revalidated(tag: HeaderValue, mut request: Request, next: Next) -> Response {
    let mut response = if has_current_copy(request.headers(), &tag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        request.headers_mut().remove(header::IF_MODIFIED_SINCE);
        next.run(request).await
    };
    let headers = response.headers_mut();
    headers.insert(header::ETAG, tag);
    headers.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    response
}

async fn guard(State(assets): State<Arc<Assets>>, request: Request, next: Next) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return not_found();
    }
    let Some(file) = public_path(assets.kind, request.uri().path()) else {
        return not_found();
    };
    // Refuse symlinks, including directory links, even at an allowed public name.
    // Deployment serves a read-only image tree; secret mounts live outside it.
    match tokio::fs::symlink_metadata(&assets.root).await {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
        _ => return not_found(),
    }
    let mut path = assets.root.clone();
    let mut tag = None;
    let mut components = file.split('/').peekable();
    while let Some(component) = components.next() {
        path.push(component);
        match tokio::fs::symlink_metadata(&path).await {
            Ok(meta)
                if !meta.file_type().is_symlink()
                    && if components.peek().is_some() {
                        meta.is_dir()
                    } else {
                        meta.is_file()
                    } =>
            {
                tag = entity_tag(&meta);
            }
            _ => return not_found(),
        }
    }
    if matches!(assets.kind, Kind::Runtime) {
        // The compressed copy may be sent in place of the file: same rule.
        path.as_mut_os_string().push(".gz");
        if let Ok(meta) = tokio::fs::symlink_metadata(&path).await
            && !meta.is_file()
        {
            return not_found();
        }
        if let Some(tag) = tag.filter(|_| revalidated(request.uri().path())) {
            return send_revalidated(tag, request, next).await;
        }
    }
    next.run(request).await
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [("cache-control", "no-store")],
        "Not found",
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use tower::ServiceExt;

    #[tokio::test]
    async fn runtime_files_are_sent_gzipped_only_to_clients_that_accept_it() {
        let dir = std::env::temp_dir().join(format!("asset-gzip-{}", rand::random::<u64>()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(dir.join("public-suffix-list.dat"), b"plain")
            .await
            .unwrap();
        tokio::fs::write(dir.join("public-suffix-list.dat.gz"), b"packed")
            .await
            .unwrap();
        let app = router(&dir, Kind::Runtime);
        for (accept, encoding, body) in [
            (Some("gzip, br"), Some("gzip"), &b"packed"[..]),
            (None, None, &b"plain"[..]),
        ] {
            let mut request = Request::builder().uri("/public-suffix-list.dat");
            if let Some(value) = accept {
                request = request.header("accept-encoding", value);
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response
                    .headers()
                    .get("content-encoding")
                    .and_then(|v| v.to_str().ok()),
                encoding
            );
            assert_eq!(
                &to_bytes(response.into_body(), 1024).await.unwrap()[..],
                body
            );
        }
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/public-suffix-list.dat.gz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        tokio::fs::remove_dir_all(dir).await.unwrap();
    }

    async fn get(app: &Router, path: &str, headers: &[(&str, &str)]) -> Response {
        let mut request = Request::builder().uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        app.clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn engine_files_are_revalidated_by_exact_version() {
        let dir = std::env::temp_dir().join(format!("asset-etag-{}", rand::random::<u64>()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let file = dir.join("public-suffix-list.dat");
        tokio::fs::write(&file, b"newer").await.unwrap();
        tokio::fs::write(dir.join("sw.js"), b"worker")
            .await
            .unwrap();
        let app = router(&dir, Kind::Runtime);
        let path = "/public-suffix-list.dat";
        let first = get(&app, path, &[]).await;
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(first.headers()["vary"], "accept-encoding");
        let tag = first.headers()["etag"].to_str().unwrap().to_owned();
        let listed = format!("\"other\", {tag}");
        for value in [&tag, &listed] {
            let same = get(&app, path, &[("if-none-match", value)]).await;
            assert_eq!(same.status(), StatusCode::NOT_MODIFIED);
            assert_eq!(same.headers()["etag"], tag.as_str());
            assert!(to_bytes(same.into_body(), 1024).await.unwrap().is_empty());
        }

        // A rollback installs a file older than the copy the browser holds.
        std::fs::write(&file, b"older").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
            .unwrap();
        let since = "Fri, 01 Jan 2100 00:00:00 GMT";
        let rolled_back = get(
            &app,
            path,
            &[("if-none-match", &tag), ("if-modified-since", since)],
        )
        .await;
        assert_eq!(rolled_back.status(), StatusCode::OK);
        assert_eq!(
            &to_bytes(rolled_back.into_body(), 1024).await.unwrap()[..],
            b"older"
        );
        assert!(
            get(&app, "/sw.js", &[])
                .await
                .headers()
                .get("etag")
                .is_none()
        );
        tokio::fs::remove_dir_all(dir).await.unwrap();
    }

    #[test]
    fn only_engine_downloads_and_the_sdk_may_be_kept_by_browsers() {
        for status in [StatusCode::OK, StatusCode::NOT_MODIFIED] {
            for (path, policy) in [
                ("/public-suffix-list.dat", "public, no-cache"),
                ("/vendor/libcurl/index.mjs", "public, no-cache"),
                ("/sdk/v1/shifter-web-proxy.js", "public, no-cache"),
                (
                    "/sdk/releases/1.0.0/client.js",
                    "public, max-age=31536000, immutable",
                ),
                ("/", "no-store"),
                ("/index.html", "no-store"),
                ("/runtime.js", "no-store"),
                ("/sw.js", "no-store"),
                ("/api/v1/session", "no-store"),
            ] {
                assert_eq!(cache_policy(path, status), policy, "{path}");
            }
        }
        for path in ["/vendor/missing.js", "/sdk/releases/1.0.0/missing.js"] {
            assert_eq!(cache_policy(path, StatusCode::NOT_FOUND), "no-store");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_compressed_copy_is_never_followed() {
        let dir = std::env::temp_dir().join(format!("asset-gzlink-{}", rand::random::<u64>()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(dir.join("secret"), b"fixture")
            .await
            .unwrap();
        tokio::fs::write(dir.join("runtime.js"), b"plain")
            .await
            .unwrap();
        std::os::unix::fs::symlink(dir.join("secret"), dir.join("runtime.js.gz")).unwrap();
        let app = router(&dir, Kind::Runtime);
        let response = get(&app, "/runtime.js", &[("accept-encoding", "gzip")]).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        tokio::fs::remove_dir_all(dir).await.unwrap();
    }

    #[tokio::test]
    async fn only_public_assets_are_readable_even_with_secrets_in_the_web_tree() {
        let dir = std::env::temp_dir().join(format!("asset-security-{}", rand::random::<u64>()));
        tokio::fs::create_dir_all(dir.join("sdk/releases/1.0.0"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(dir.join("control/.secrets"))
            .await
            .unwrap();
        for file in [
            "control/index.html",
            "control/app.js",
            "control/.env.captcha",
            "control/.secrets/key",
            "control/app.js.bak",
            "control/credentials.json",
            "sdk/releases/1.0.0/client.js",
            "sdk/releases/1.0.0/.env",
        ] {
            tokio::fs::write(dir.join(file), b"fixture").await.unwrap();
        }
        let app = Router::new()
            .nest_service("/sdk", router(dir.join("sdk"), Kind::Sdk))
            .fallback_service(router(dir.join("control"), Kind::Control));
        tokio::fs::create_dir_all(dir.join("control/base.css"))
            .await
            .unwrap();
        tokio::fs::write(dir.join("control/base.css/index.html"), b"fixture")
            .await
            .unwrap();
        for path in [
            "/",
            "/index.html",
            "/app.js?cache=1",
            "/sdk/releases/1.0.0/client.js",
        ] {
            for method in [Method::GET, Method::HEAD] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method(method)
                            .uri(path)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK, "{path}");
            }
        }
        for path in [
            "/base.css",
            "/.env.captcha",
            "/.secrets/key",
            "/app.js.bak",
            "/credentials.json",
            "/%2eenv.captcha",
            "/%252eenv.captcha",
            "/../.env",
            "/%2e%2e/.env",
            "/app.js/../.env.captcha",
            "/app.js%00",
            "//app.js",
            "/sdk/src/client.js",
            "/sdk/releases/1.0.0/.env",
            "/sdk/releases/1.0.0/../../src/client.js",
            "/sdk/releases/1.0.0/client.js.bak",
            "/sdk/releases/1.0.0%2fclient.js",
        ] {
            for method in [Method::GET, Method::HEAD] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method(method)
                            .uri(path)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
                assert!(
                    !to_bytes(response.into_body(), 1024)
                        .await
                        .unwrap()
                        .windows(7)
                        .any(|w| w == b"fixture")
                );
            }
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                dir.join("control/.env.captcha"),
                dir.join("control/style.css"),
            )
            .unwrap();
            std::os::unix::fs::symlink(
                dir.join("sdk/releases/1.0.0"),
                dir.join("sdk/releases/1.0.1"),
            )
            .unwrap();
            for path in ["/style.css", "/sdk/releases/1.0.1/client.js"] {
                let response = app
                    .clone()
                    .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            }
        }
        tokio::fs::remove_dir_all(dir).await.unwrap();
    }
}
