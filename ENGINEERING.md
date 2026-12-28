# Shifter Web Proxy — Engineering Guide

A web proxy that combines **Scramjet in the browser**, **HAProxy (local TCP or HTTPS/WSS termination)**, **Rust Wisp gateways**, **Redis session enforcement**, and **Shifter residential proxies**.

Visitors enter a website, choose an exit country, and browse inside the page without configuring their browser’s proxy settings. Each visitor receives a server-generated sticky session ID. The gateway adds the upstream credentials and country targeting on the server.

**Status: shared browser SDK and server-verified reCAPTCHA v2 implemented.** The hosted entry point is `/sdk/v1/shifter-web-proxy.js`, exposing `ShifterWebProxy.create()`. Production API access uses site-bound anonymous bearer credentials; the legacy cookie API exists only in synthetic test mode. Production activation still requires real CAPTCHA credentials and final acceptance on both websites. This does not establish a unique-person identity or universal destination compatibility.

For the product overview, see [README.md](README.md). An offline HTML version of this guide is included at [docs/engineering.html](docs/engineering.html).

## Contents

- [What is included](#what-is-included)
- [Shared SDK integration](#shared-sdk-integration)
- [Architecture](#architecture)
- [Repository and secret policy](#repository-and-secret-policy)
- [Requirements](#requirements)
- [Quick start with synthetic traffic](#quick-start-with-synthetic-traffic)
- [Using a real Shifter account](#using-a-real-shifter-account)
- [HTTPS/WSS deployment](#httpswss-deployment)
- [Configuration reference](#configuration-reference)
- [Redis security rules](#redis-security-rules)
- [Session lifecycle and limits](#session-lifecycle-and-limits)
- [Browser integration and isolation](#browser-integration-and-isolation)
- [API reference](#api-reference)
- [Gateway forwarding and destination policy](#gateway-forwarding-and-destination-policy)
- [HAProxy, regions, and recovery](#haproxy-regions-and-recovery)
- [Testing and validation](#testing-and-validation)
- [Operations and troubleshooting](#operations-and-troubleshooting)
- [Project layout](#project-layout)
- [Dependencies and reproducibility](#dependencies-and-reproducibility)
- [Production work still required](#production-work-still-required)

## What is included

- Trusted browsing controls: destination input, country selector, Browse, Back, Forward, Reload, Stop, remaining time, remaining bytes, and status messages.
- An embedded Scramjet runtime using bare-mux and libcurl transport.
- Two Rust gateway replicas, a Rust session API, Redis, and an HAProxy connection balancer.
- Country selection and a cryptographically random 128-bit SID per browsing assignment.
- Shared time/byte allowances, single-use transport tickets, one active connection per visitor, stream admission limits, revocation, and expiry.
- An authenticated SOCKS5 connector that sends every destination stream through a configured Shifter regional endpoint.
- Synthetic destination/login fixtures, integration checks, outage tests, and a 1,000-session load test.
- Explicit, bounded live smoke tests for country targeting, sampled sticky IP behavior, and TLS forwarding.
- Example configuration files and a bootstrap script that creates ignored local copies.

The SDK includes reCAPTCHA v2; live use requires configured credentials. Fingerprint identity is not part of this integration.

## Web proxy page example

`web/control/index.html` retains the Shifter landing page and browser toolbar. Its `app.js` is a UI adapter: it consumes SDK state and invokes methods; API calls, CAPTCHA, runtime messages, polling, expiry, and cleanup live in the SDK. `web/control/minimal.html` demonstrates a different interface using the same library.

Search validates the address and opens the library-owned reCAPTCHA v2 modal. Closing it or pressing Escape cancels. A successful challenge is verified by the API before browsing starts. Navigation, reload, and location changes within an active session do not require another challenge. Every landing-page Search does. Failed or unavailable CAPTCHA never grants access.

The browser retains Back, Forward, Reload, country selection, the URL field, time/data allowance, End session, return-to-home, and resume controls. The website owns these visuals and the loading overlay. The SDK owns the destination iframe and emits state for the website to render.

## Shared SDK integration

The examples use reserved origins `https://example.com`, `https://second.example.com`, and `https://staging.example.com`. Set your actual origins only in the ignored production environment file; production startup requires an explicit `INTEGRATIONS` value. No `www`, HTTP, wildcard, or other subdomain is implicitly included; add an explicit `https://*.example.com` entry to allow its subdomains. Loading the public JavaScript does not grant authorization; API and runtime origins are checked separately.

```html
<div id="proxy-view" style="height:70vh"></div>
<script src="https://proxy.example.net/sdk/v1/shifter-web-proxy.js"></script>
<script>
const proxy = ShifterWebProxy.create({
  container: document.querySelector('#proxy-view')
});
proxy.subscribe(state => {
  // Render your controls using state.active, busy, loading, countries,
  // country, url, session, remainingSeconds, persistent and error.
});
proxy.init().then(() => {
  // Enable your Search control. Call from its submit handler:
  // proxy.search({url: address.value, country: country.value});
}).catch(error => console.error(error.message));
</script>
```

`create()` returns immediately; `init()` waits for the selected release and configuration. Methods return promises. `subscribe(callback)` invokes the callback immediately and returns an unsubscribe function. `getState()` returns a defensive copy. One instance may own a container at a time.

| Method | Contract |
| --- | --- |
| `init()` | Fetch allowed-site configuration and restore available allowance; does not start browsing |
| `search({url, country})` | Validate, display CAPTCHA, authorize, and browse; rejects with `CANCELLED` on dismissal |
| `navigate(url)` | Navigate an active session without another CAPTCHA |
| `back()`, `forward()` | Traverse destination history |
| `reload()` | Reconnect with the same assignment/allowance after lease release |
| `changeCountry(country)` | Revoke old assignment, clear website state, preserve allowance, and navigate |
| `stop()` | Revoke access and await runtime cleanup; retain anonymous identity |
| `destroy()` | Abort SDK work, detach iframe/listeners/timers, and release the container; does not reset server allowance |
| `subscribe(callback)`, `getState()` | Read UI state without exposing credentials or tickets |

State status is `idle`, `initializing`, `ready`, `verifying`, `connecting`, `browsing`, `interrupted`, `stopped`, `expired`, `exhausted`, or `destroyed`. Errors contain `code` and `message`. Handle rejected promises; only `CANCELLED` normally needs no error message. Concurrent operations reject with `BUSY`. A storage-disabled browser uses memory and reports `persistent: false`.

The default API origin is the loader's origin. `apiOrigin` is an optional local-integration override. `nonce` can be supplied for CSP-authorized injected scripts/styles; the loader inherits its script nonce by default. Neither option changes server authorization.

### Older browser API compatibility

SDK 1.0.6 uses a request AbortController with a 15-second timer and forwards instance destruction to that controller. The deadline covers both the HTTP request and its response body; timers and abort listeners are released after each attempt. Safe API reads and one-use ticket requests retain their existing two retries. Ambiguous mutations are never automatically repeated.

Brave 1.45.133 uses Chromium 107.0.5304.141 ([official release](https://github.com/brave/brave-browser/releases/tag/v1.45.133)). Chromium added `AbortSignal.any()` in version 116 ([compatibility data](https://github.com/mdn/browser-compat-data/blob/main/api/AbortSignal.json)). The earlier SDK called that helper before sending a request, and its catch block misclassified the resulting TypeError as `NETWORK_UNAVAILABLE`, displaying “Connecting to the web proxy. Please try again shortly.” Removing the helper in regression tests reproduces that exact error with the previous code and succeeds with 1.0.6. This explains a deterministic API failure on an unmodified Chromium 107 engine; it does not prove every destination works in that older browser. The full browser fixture can disable both `AbortSignal.any()` and `AbortSignal.timeout()` with `--legacy-api-compat`.

### Mobile browser setup

The runtime uses native SharedWorkers when available. On engines without SharedWorker support, a dedicated worker owned by the trusted outer runtime hosts the same BareMux transport. Fresh MessagePorts connect the runtime, rewritten documents and service worker to that transport. The vendor build patches both BareMux copies, including the one bundled in Scramjet, and checks the pinned channel-setup code before applying the patch. Destination websites retain their native SharedWorker feature detection. Authorization, one-use tickets, private Redis enforcement and quotas use the same paths.

Cleanup always clears the pinned `$scramjet` database and also clears other databases when enumeration is available. Missing `indexedDB.databases()` no longer fails cleanup. Opening a nonexistent database aborts its creation so Scramjet can install its own schema. Aborted transactions fail cleanup. Cleanup has a six-second deadline; runtime configuration reads have a five-second abort deadline, and engine initialization, suffix data, worker registration/activation and transport setup each have a twelve-second deadline. The SDK retains its twenty-second readiness deadline. A setup failure updates the preparation screen and SDK error state. Reload repeats a failed reset before starting; stale messages cannot authorize a failed runtime.

Browsers or embedded webviews that block service workers or required site storage receive an actionable setup error. A setup/storage failure is not evidence of a bad residential exit, so it does not rotate the SID. Reported browser/device combinations still need acceptance on those physical devices; desktop feature-disable tests establish fallback behavior, not complete Android compatibility.

### Automatic connection recovery

SDK 1.0.6 negotiates a runtime heartbeat over the existing origin/source/channel/engine-bound bridge. A visible, active embed probes every five seconds and replaces the outer runtime iframe after 15 seconds without a matching reply (up to 20 seconds from a crash). Hidden tabs and host suspension reset the probe deadline. Replacement uses the bounded recovery endpoint, retires the old lease, then loads `index.html` without running storage reset. Each outer runtime generation installs a fresh service worker in the same scope and waits for it to control the frame; this replaces stale engine/transport state while retaining the IndexedDB cookie jar. A narrow compatibility shim serializes v1’s persisted cookie objects before loading them because the pinned `CookieStore.load` implementation otherwise ignores objects. The session keeps its SID, country, expiry, consumed bytes and persisted website storage; the address is opened as GET, never replaying a form body. In-memory page state and navigation history cannot survive renderer loss. Stop, expiry, destruction and explicit navigation cancel pending recovery; Reload or navigation can rebuild an interrupted runtime. The watchdog requires the updated runtime’s heartbeat capability, so older runtimes continue to work without false alarms.

The neutral worker error document retains a script-blocking CSP but omits its own `frame-ancestors`; the enclosing runtime’s configured ancestor allowlist protects the embed. Browser-generated inaccessible error documents are reported as errors rather than successful loads.

SDK 1.0.6 silently retries a failed GET document navigation at most twice, keeping `loading: true` and the website's branded overlay visible. Backoffs are 300 and 600 milliseconds; each reconnect waits 6.5 seconds for the previous gateway lease to retire before requesting a fresh one-use ticket. Stop, a new SDK operation, destruction, or expiry cancels queued recovery. After the retry budget is exhausted, the SDK sets `status: interrupted`, releases the overlay, and leaves browser controls available without displaying a connection-error banner.

A thrown WebSocket connection failure reconnects with the existing SID. A transient SOCKS connection failure can rotate the SID only when the active gateway has recorded that failure for the requested hostname and session revision. Rotation preserves country, region, expiry, used bytes, and byte limit. The atomic Redis operation rejects stale/concurrent recovery, inactive sessions, and more than two recoveries in a 30-second window. The old lease is never cleared early. Redis failures deny recovery.

Website HTTP errors, CAPTCHAs, and login pages are normal responses and pass through unchanged. Failed POST/PUT submissions, engine errors, destination policy/DNS rejection, explicit upstream authentication rejection, and exhausted/expired authorization are not automatically replayed. Recovery applies to failed document loads, not arbitrary background requests or embedded widgets. Changing a residential SID may affect a destination's IP-bound login or session.

The runtime replaces failed document responses with a neutral placeholder before they reach the screen. A short-lived, one-use capability held by the service worker lets the trusted runtime retrieve the actual request method and failure classification; destination HTML and untrusted window messages cannot manufacture that classification. Existing SDK releases receive a friendly error, while 1.0.2 negotiates automatic recovery over the existing v1 protocol. Reloading a website using the stable hosted SDK loader picks up the update after deployment; site adapters render `state.loading` directly, without a second loading timeout that could reveal a recovery in progress.

SDK 1.0.3 retries API reads and ticket issuance up to twice (500/1000 ms backoff) on network failures or unstructured gateway 502/503/504 responses. Failed background session checks stay silent, preserve the destination and SID, and back off up to 30 seconds; the local expiry clock keeps running. Explicit authorization, quota, and storage refusals are not treated as transient gateway failures. Mutating session requests and destination form submissions are not blindly replayed. Slow-page timeouts release the overlay without a warning banner.

The runtime routes Scramjet v1's injected WASM script through the engine's JavaScript wrapper; raw WASM fetches and reset assets still bypass engine configuration. On browsers without transferable request streams, the service worker buffers request bodies up to 8 MiB before the first BareMux send, preserving method, headers and bytes. Larger buffered uploads fail before sending. Capable browsers keep streaming. This addresses a reproducible request-stream compatibility gap; it does not guarantee that Google will accept a proxy IP or that every CAPTCHA works. A destination CAPTCHA remains on its existing SID and is never used as a reason to rotate an IP automatically.

The runtime seeds Scramjet v1's Public Suffix List cache from a bundled snapshot before starting destination requests. Without that cache, concurrent cross-origin requests download the list through the residential connection; a failed list download can abort an unrelated script or image. The first website request waits for the IndexedDB transaction to commit, and starting fails if the bundled data is missing or invalid; Reload downloads it again. The one-hour cache covers the maximum 30-minute session and is refreshed whenever the outer runtime is recreated. No domain rules are removed and no destination checks are bypassed.

The suffix list, the transport and the engine's WASM file are the largest downloads, so they load after the runtime reports `ready` and share a 75-second limit; the other setup steps keep 12 seconds. `scripts/vendor.mjs` writes `.gz` copies of the suffix list and the engine files, and the gateway sends them to browsers that accept gzip (about 1.2 MB instead of 3.2 MB for the list, transport, engine script and WASM file). A `.gz` path is not public itself. Browsers may keep these files (`Cache-Control: public, no-cache`), but ask before each use whether they changed. The answer compares an `ETag` made from the file's size and modification time, so a rollback to an older image also replaces the kept copy. Every other runtime file stays `no-store`. Without the `.gz` copies the plain files are served. The connection ticket lasts 30 seconds from `ready`. When these downloads take over 20 seconds, the runtime does not use it: it reports a `websocket` failure to the SDK, whose recovery requests a new ticket and reconnects about 7 seconds later. SDK releases before 1.0.2 have no recovery, so there the visitor selects Reload.

An incomplete successful GET script or stylesheet response is retried once on the same transport before Scramjet's empty 500 reaches the page. This only applies when reading a 2xx response body fails; website HTTP errors, connection refusals, rewriting errors, other resource types, and non-GET requests are not retried by this path. Both attempts remain subject to the existing session authorization and byte accounting. This does not establish the cause of every blank page or guarantee YouTube compatibility.

The browser transport is pinned to libcurl-transport 1.5.2, which integrates with the existing bare-mux worker and authenticated Wisp gateway. In local US comparisons, Epoxy returned failed response-body reads for YouTube application bundles and left the page on placeholders, even when video playback worked. Changing only the transport to libcurl loaded those bundles and the full interface. The exact defect inside Epoxy remains unconfirmed; this change does not require a Scramjet v2 migration or a new residential session.

The vendoring step patches libcurl.js to propagate transfer failures to the response stream after headers have arrived. Without that patch, an interrupted script can look like a successful truncated response. The synthetic browser fixture deliberately interrupts a 200 script body and verifies the single retry executes the complete script. TLS verification stays enabled; local US checks accept a valid certificate and reject expired, wrong-hostname, and self-signed certificates.

The rewritten-document bootstrap disables the native `Document.startViewTransition` and `Element.startViewTransition` APIs before destination scripts run. Sites select their normal DOM-update fallback. This avoids a reproduced Chrome 155 compositor crash in a proxied YouTube frame; the embedding website and trusted runtime retain the native APIs. Local crash dumps identify a compositor `map::at` failure, rather than establishing an out-of-memory cause. Dependency builds fail if either patched upstream location changes, so upgrades require explicit review.

The gateway explicitly flushes queued Wisp CONTINUE packets after reading upload data. The pinned Wisp library otherwise leaves them buffered until another outgoing write, which can stall an upload waiting for renewed credits. A 64 KiB binary POST regression crosses the four-packet receive window and checks the complete response byte-for-byte. TLS certificate verification, stream admission, destination policy, authorization, expiry and byte accounting remain enabled.

Gateway DNS lookups for one hostname share an in-flight result, with at most 512 cached entries lasting 30 seconds. This includes the shared Shifter upstream hostname, avoiding a separate lookup for every destination stream. One failed lookup is retried within the existing connection timeout. Every resolved destination address still passes the destination policy, and the validated IP is pinned in the SOCKS request. `RUST_LOG=shifter_web=debug` enables connection-stage diagnostics without logging destination URLs, session IDs, or upstream credentials; the default remains `shifter_web=info`.

### CAPTCHA configuration

Register both production website domains and the explicitly enabled staging hostname `staging.example.com` on the existing standard v2 checkbox key. The **site key is public**, including in GitHub. The **secret is private** and must never enter SDK code, HTML, URLs, repository files, or logs. Set `RECAPTCHA_SITE_KEY` and mount `RECAPTCHA_SECRET_FILE` only in the API container. The API needs outbound HTTPS to Google's fixed SiteVerify endpoint. Google responses must be successful, free of error codes, and match the exact caller hostname. Google enforces the response token's two-minute lifetime; the returned challenge timestamp is validated as a load timestamp, not mistaken for when the user solved it. A SHA-256 token reservation in Redis rejects concurrent replay; raw CAPTCHA responses are not stored. See [Google verification](https://developers.google.com/recaptcha/docs/verify).

For local real-CAPTCHA development, add `compose.captcha.example.yaml` as an overlay, set the public key and local secret-file path in ignored configuration, and register localhost on a development key. The overlay mounts the secret only in the API. Synthetic browser tests instead use the disposable test stack; Google test tokens are not automatically accepted by its Redis-backed mock verifier.

If Google reports a widget error, the SDK keeps its frame and modal open so Google's own message remains visible, and offers Try again or Close. It does not reset/remove the frame automatically on that error: doing so hides domain/key errors and produces misleading canceled network requests. Only a completed challenge can call the session API. Script-load failures and expired challenges also offer an explicit retry. For a localhost rejection, verify that the exact site key returned by the local API is the key whose domain settings you saved in Google; changing another key does not affect the running demo.

Production startup rejects missing credentials and Google's public test credentials. Synthetic tests seed random one-use challenge hashes in private Redis; those records are read only in `APP_ENV=test`. There is no configurable Google verifier URL or bypass switch.

#### Cap (self-hosted CAPTCHA)

`CAPTCHA_PROVIDER` selects the verifier: `recaptcha` (the default), `cap`, or `cap-staging`. With `cap`, the API verifies Cap tokens against a self-hosted Cap service instead of Google. Cap tokens carry no hostname, so every `INTEGRATIONS` origin (wildcard patterns included, written exactly as in `INTEGRATIONS`) needs its own site key. `CAP_SITES_FILE` names an API-only private JSON file of `[{"origin", "siteKey", "secret"}]` entries; startup refuses a missing or unreadable file, an origin without a key, a key for an origin not in `INTEGRATIONS`, a shared key, a key outside `[A-Za-z0-9_-]` (at most 64 characters), or an empty secret. The API posts `{secret, response}` to `<CAP_VERIFY_URL>/<siteKey>/siteverify` with the key of the integration that matched the request's origin, never a key supplied by the browser. A 200 answer with `success: true` accepts the token; `success: false`, 400, 403 and 404 reject it; any other answer or a connection failure returns `CAPTCHA_UNAVAILABLE`. `CAP_VERIFY_URL` (default `http://capd:3000`) may be plain HTTP because it is meant for the private Compose network beside the API; the site secrets cross that network. `CAP_PUBLIC_URL` is the public bare origin browsers load the widget and challenges from, HTTPS in production. `/api/v1/config` then answers `captchaProvider: "cap"`, the integration's `captchaSiteKey`, `capEndpoint` (`<CAP_PUBLIC_URL>/<siteKey>/`) and `capAssets` (`<CAP_PUBLIC_URL>/assets/`).

`CAPTCHA_ACCEPT_BOTH=true` (with `CAPTCHA_PROVIDER=cap`) accepts both kinds of token during a cutover or rollback: a token containing `:` goes to Cap, any other token to Google, and a rejected token never falls back to the other verifier. Real reCAPTCHA credentials are then required even outside production, and the setting is refused in `APP_ENV=test`. `/api/v1/config` advertises Cap only to SDKs that send `?captcha=cap`; older SDKs keep the reCAPTCHA key.

`CAPTCHA_PROVIDER=cap-staging` is a pilot mode for one development API whose single integration is exactly its HTTPS `CONTROL_ORIGIN`. It verifies against `http://capd:3000` with `CAP_STAGING_SITE_KEY` and the secret file `CAP_STAGING_SECRET_FILE`. `/api/v1/config` still reports `captchaProvider: "recaptcha"` with the pilot key in `captchaSiteKey`, so only the pilot page can use it, not the SDK. Startup refuses it outside a development API.

### Download restrictions

SDK 1.0.7 and the accompanying hosted runtime disable downloads in both iframe sandbox layers. The service worker checks upstream response headers before Scramjet reads or rewrites the body: attachment/unknown dispositions, executable/archive MIME types and dangerous filenames are denied. Navigation responses must have an explicitly allowlisted display MIME type; missing, unknown and unsupported media types (including TIFF) are denied. Media subresource requests are not restricted to this navigation allowlist. Redirect destinations are checked on their subsequent request. The same policy covers fetch, script/style retries, POST and partial responses. A blocked navigation renders a responsive, dark 403 “Downloads are disabled” notice explaining that malware-related abuse violates the Terms of Service and the restriction applies to all files. It directs visitors to the existing proxy Back button or address controls. The notice uses only inline HTML/CSS/SVG, with no scripts, external assets, or destination details; its CSP permits inline styling only. Blocked subresources return an empty 403. The worker cancels rejected bodies without waiting for transport cancellation and does not trigger connection recovery for a policy denial.

A CSP sandbox is appended after rewriting every proxied navigation response. It omits download, popup and top-navigation permissions and remains effective if a page removes its iframe sandbox attribute. Normal HTML, scripts, styles, images, JSON, WebAssembly and binary API fetches remain supported, subject to the response policy. Fetch/XHR requests for `.js` assets require a JavaScript MIME type and no attachment disposition; navigating to the same script filename remains blocked. This intentionally blocks legitimate attachment downloads too. Browser formats and website compatibility still require testing; a supported MIME type is not a malware verdict.

These are browser-side browsing restrictions, not a guarantee that malware bytes never pass through the relay or that a user cannot save already-received data. The Wisp backend still relays opaque HTTPS connections. Deliberate custom-client abuse and server-side malware inspection require a separate architecture change.

Deploy the updated runtime assets to **every serving region**, along with immutable SDK `1.0.7` assets and the stable `/sdk/v1/shifter-web-proxy.js` loader. The Docker image includes both, so rebuild and redeploy it through the normal release process. Existing stable-URL website integrations need no adapter changes; reload open tabs to pick up the new SDK and runtime worker. Integrations pinned to an immutable older release must update their pin. Publishing only the SDK does not install response filtering. Historical releases remain unchanged for rollback; rolling back these components can restore download capability.

### Release and rollback

Maintain source only under `web/sdk/src/`. `node scripts/build-sdk.mjs <version>` creates/verifies immutable files and a SHA-256 manifest. With no argument the script verifies the newest published assets against source, independently of the loader. It rejects changed content for an existing version. Deploy the new release files to every serving replica and verify them there before promoting `RELEASE` in `web/sdk/v1/shifter-web-proxy.js` as a separate change.

The loader uses `Cache-Control: public, no-cache`; release assets use a one-year immutable cache. Each page imports one fixed release. Rollback changes the loader's release target; existing page instances keep their release until reloaded. Retain old release directories. v1 releases must preserve protocol 1 so the runtime supports the current and previous SDK release; introduce `/sdk/v2/` for a breaking contract. Release 1.0.4 adds runtime heartbeat detection and replacement without a new CAPTCHA, plus an embeddable worker failure document. Release 1.0.3 adds silent status-check retries and removes connection/slow-page notices. The accompanying runtime fixes injected WASM routing and unsupported request-stream transfers. Release 1.0.2 adds bounded proxy recovery. Releases 1.0.1 (CAPTCHA error-frame handling) and 1.0.0 remain available for rollback.

Deploy the API and assets before changing website adapters, and disable the old production session creation at that cutover. Old cookie sessions are not imported: visitors complete a fresh CAPTCHA for a new origin-scoped identity. Update Redis ACLs before deploying; missing permissions fail closed.

## Architecture

```text
Visitor browser
  |
  +-- http://localhost:8080
  |      HAProxy TCP listener
  |          -> Rust API / trusted browsing controls
  |          -> Redis: identity-linked daily allowance and tickets
  |
  +-- http://localhost:8081
         HAProxy TCP listener / leastconn
             -> Rust gateway A or B
                 |-- serves Scramjet, bare-mux, libcurl, and service worker
                 |-- redeems Wisp ticket and claims connection ownership
                 |-- validates destination and reserves destination bytes
                 |
                 +-- authenticated SOCKS5 -> blr.p.shifter.io:443
                                                -> residential exit
                                                -> destination website
```

Scramjet rewrites proxied website behavior in the visitor’s browser. Wisp carries multiplexed destination TCP streams over a WebSocket. The Rust gateway provides the session-specific upstream connector; Scramjet does not receive the residential proxy credentials.

The same Rust binary has two roles:

| Role | Responsibility | Secret access |
| --- | --- | --- |
| `api` | Trusted controls, country list, session lifecycle, ticket issuance | Does not load the upstream credential file |
| `gateway` | Runtime assets, authenticated Wisp, DNS/destination checks, SOCKS forwarding | Reads the mounted upstream credential file |

Redis is shared across the API and gateway replicas. No process-global proxy URL is changed when a visitor selects a country. Upstream authenticated connections are not pooled across visitors.

## Repository and secret policy

**Only portable examples of deployment and credential configuration belong in this repository.** Real accounts, passwords, machine paths, resolved configuration, operational logs, session records, live IP evidence, and local validation reports remain outside Git.

| Tracked example | Generated local file | Purpose |
| --- | --- | --- |
| `compose.example.yaml` | `compose.yaml` | Local development topology |
| `compose.test.example.yaml` | `compose.test.yaml` | Synthetic upstream and isolated test database |
| `compose.production.example.yaml` | `compose.production.yaml` | HTTPS ingress and applications connected to existing private Redis |
| `deploy/haproxy.production.example.cfg` | `deploy/haproxy.production.cfg` | TLS certificates, HTTPS routing, redirects and WSS |
| `deploy/production.example.env` | `.env.production` | Hostnames and private certificate/secret paths |
| `deploy/haproxy.example.cfg` | `deploy/haproxy.cfg` | TCP listeners, balancing, DNS resolution, health checks |
| `.env.example` | `.env` | Non-secret mock defaults; local credential-file path for live mode |
| `tests/fixtures/credentials.example.toml` | `tests/fixtures/credentials.toml` | Public synthetic values accepted only by the mock fixture |
| `examples/shifter-credentials.example.toml` | A file under `.secrets/` or outside the checkout | Placeholder schema for a real upstream account |

The synthetic fixture values are deliberately non-secret test data; they are not a working Shifter account.

Run `sh scripts/configure.sh` to generate missing local files. It never overwrites an existing local configuration. Generated files are created with restrictive permissions. Before adopting updated templates, compare them with your local copies and apply changes deliberately.

`.gitignore` excludes local YAML/CFG/TOML files, environment files, credentials directories, certificates/keys, build products, logs, artifacts, and local-only research/report files. Explicit `*.example.*` templates, dependency manifests, source, tests, CI definitions under `.github/`, and this documentation are tracked. CI fails when a tracked file matches `.gitignore` or tracked text contains a private key block or an absolute home-directory path. `.dockerignore` uses a build-context allowlist so local configuration and evidence do not enter Docker builds.

The HTTP server never serves the repository root. Both the API's demo and the gateway serve only explicitly allowed browser assets from their respective `web/control`, `web/runtime`, and published `web/sdk` directories. Unknown files, dotfiles, configuration, backups, SDK source directories, source maps, encoded aliases, traversal paths, and symlinked assets return 404 with `Cache-Control: no-store`. Adding a new public asset requires updating `src/public_assets.rs`; SDK releases accept numeric `major.minor.patch` directories and only the release's client, CAPTCHA module, and manifest. Runtime dependencies remain at their pinned versions.

Keep `.env.captcha` and `.secrets/recaptcha-secret` outside `web/`, ignored by Git, with host permissions 600 (the `.secrets` directory should be 700). The public site key is intentionally returned by `/api/v1/config`; the private secret is mounted read-only at `/run/secrets/recaptcha_secret` only in the API container, never in gateway containers, container environment variables, or images. Docker build exclusions also cover nested secret directories, environment/configuration files, keys, backups, and database files accidentally placed beneath an allowed source directory. Production serves a read-only container filesystem; do not mount the checkout, secret directories, or writable content into public asset roots. Git ignore rules alone do not provide HTTP protection.

`node tests/public-files.mjs` probes the running local demo and runtime using raw GET/HEAD paths (including traversal and percent encoding) and checks that required public assets still load. The same denial probes run against the disposable production HTTPS ingress in `tests/https-deployment.mjs`. Rust tests plant synthetic sensitive files and symlinks inside a temporary public tree to verify that the guard denies them even when present. `node tests/build-context.mjs` builds a disposable image with synthetic secret files to verify Docker's actual exclusion rules. Local validation does not verify an existing public deployment; deploy these changes before relying on them at `proxy.example.net`.

Never put a real password in a template, a command-line argument, a Docker build argument, a frontend bundle, an issue, or a test-output file. Git ignore rules do not remove previously committed data: inspect the staged diff before every push.

## Requirements

- Docker with the Compose plugin, a running local Docker engine, support for BuildKit cache mounts and bridge gateway mode `isolated` (validated locally with Engine 29.4.0).
- A browser with service workers, WebAssembly, and either SharedWorkers or dedicated workers. Browser compatibility beyond the observed local fixture flows is not established.
- Node.js 24 when running the host-side test scripts or vendoring assets outside Docker.
- Rust/Cargo compatible with Rust 1.94.1 when running host-side Rust checks. The Docker build includes the pinned toolchain.
- Python 3.11 or newer for `tests/secret-scan.py`; Python 3 for the offline README renderer.
- Available loopback ports 8080 and 8081 for the normal stack, or 8180 and 8181 for the isolated SDK test runner.

The build fetches pinned dependencies and base images. After the images and assets exist locally, the mock destination does not require a real upstream account or destination Internet traffic.

## Quick start with synthetic traffic

```sh
git clone https://github.com/leftclick-io/web-proxy.git
cd web-proxy

# Optional explicit bootstrap; stack.sh also runs it automatically.
sh scripts/configure.sh

# Build and start the API, two gateways, Redis, HAProxy, and mock upstream.
sh scripts/stack.sh mock
```

Open **http://localhost:8080** to inspect the UI. Synthetic backend tests use `http://fixture.test/` and never consume paid upstream traffic. Browser Search now requires verification: the mock backend accepts only one-use challenge records seeded directly by tests, not arbitrary checkbox state or Google's public test responses. Use the disposable SDK runner below for automated checks; use the local CAPTCHA overlay for real verification.

The fixture displays the configured exit country and a synthetic assignment marker. It provides a JavaScript fetch, navigation links, redirects, a synthetic username form, and a second virtual origin for cookie-isolation checks. Use only synthetic identities with the fixture.

Only the HAProxy listeners are published to the host:

| URL | Purpose |
| --- | --- |
| `http://localhost:8080` | Trusted controls and session API |
| `http://localhost:8081` | Isolated runtime origin and Wisp endpoint |

Use `localhost` consistently. Origin checks expect these exact origins; replacing the host with `127.0.0.1` changes the origin even though both reach loopback.

Localhost HTTP supports the service-worker secure-context exception. It does not validate production HTTPS certificates, WSS termination, or a production origin layout.

To stop the project while retaining its Redis volume:

```sh
sh scripts/stack.sh down
```

## Using a real Shifter account

The repository does not include a real credential file or a path to anyone’s existing secrets.

Create a private local file from the placeholder schema:

```sh
mkdir -p .secrets
chmod 700 .secrets
cp examples/shifter-credentials.example.toml .secrets/shifter.toml
chmod 600 .secrets/shifter.toml
```

Edit that ignored file locally and replace the placeholders with your account and password. The expected TOML structure is:

```toml
[shifter]
account = "YOUR_ACCOUNT"
password = "REPLACE_LOCALLY"
```

The account may include the `customer-` prefix; the loader removes it before constructing the full username. Supply the base account, not a username already decorated with country/SID flags.

Edit the ignored `.env` file:

```dotenv
SHIFTER_CREDENTIALS_FILE=./.secrets/shifter.toml
SHIFTER_REGION=blr
SESSION_SECONDS=86400
BYTE_LIMIT=10000000000
```

Then start live development mode:

```sh
sh scripts/stack.sh live
```

The credential file is mounted read-only at `/run/secrets/shifter_credentials` in each gateway. The non-root container user must be able to read the mount under your Docker engine’s host-file permission mapping. If access fails, provision a suitably owned/group-readable secret for UID 10001; do not solve it by committing the file or making the secret world-readable.

The default regional hostname is `blr.p.shifter.io:443`. The selected exit country remains independent of this regional ingress setting.

Switching between mock and live recreates the application containers and interrupts current requests. The profiles use separate Redis databases: mock uses DB 1; live development uses DB 0. The live command removes the orphaned mock fixture container.

## HTTPS/WSS deployment

Use `compose.production.example.yaml` as a **standalone** stack. Do not merge it with `compose.example.yaml`, which supplies local HTTP and unauthenticated Redis. The production example uses your existing Redis and does not create, publish, or modify it.

```sh
sh scripts/configure.sh
mkdir -p .secrets/https .secrets/redis-tls
```

Edit the ignored `.env.production` generated from `deploy/production.example.env`:

- `RUNTIME_HOST=proxy.example.net` is the public gateway hostname. Point its DNS record at the ingress host. Only HAProxy publishes ports 80 and 443. The API and gateway listeners stay on the internal ingress network; gateways have a separate outbound network for Shifter.
- `INTEGRATIONS` maps exact HTTPS origins to stable website IDs. The production environment example keeps `https://example.com` (`shifter`) and `https://second.example.com` (`ip-info`) and adds `https://staging.example.com` (`shifter`) for staging. Origins must be unique; explicitly configured aliases may share a site ID and its bearer-identity/quota namespace. Browser storage remains separate per origin, and CAPTCHA verification still checks the exact requesting hostname. Set the same mapping in API and gateways. Website IDs namespace quotas; do not rename them during an ordinary release. There is no built-in production allowlist; production startup requires this explicit setting. No implicit `www`, other subdomains, or localhost are added. An origin of the form `https://*.example.com` explicitly allows every subdomain at any depth (`https://abc.example.com`, `https://a.b.example.com`) but not the apex, so list `https://example.com` separately when it is needed. Wildcards must be the whole leftmost label and cover a domain, not a bare top-level domain. An exact origin always wins over a wildcard, and CAPTCHA verification checks the concrete requesting hostname. CORS, `frame-ancestors`, and the runtime parent check apply the same rule.
- Set `TLS_CERT_DIR` to a directory containing one or more `.pem` files, each with the full certificate chain followed by its private key. The certificate must cover `proxy.example.net` (or the configured `RUNTIME_HOST`). Provision certificates through your existing certificate manager or ACME DNS challenge workflow. The example does not issue or renew certificates automatically. Mount only the needed server PEM files, not an entire CA/ACME account directory.
- Set `REDIS_NETWORK` to the existing Redis Docker network. It must be an internal bridge with IPv4/IPv6 gateway mode `isolated`, no Redis published ports, and only Redis/API/gateways as members. HAProxy never joins it. For Redis on separate private infrastructure, adapt the application state-network attachment and firewall policy to that deployment; the supplied Compose topology assumes a shared Docker network.
- Set `REDIS_URL_SECRET_FILE` to an ignored file containing `rediss://USER:URL_ENCODED_PASSWORD@PRIVATE_REDIS_HOST:6379/0` for production Redis with verified TLS. The hostname must resolve only to private addresses. Use a dedicated named ACL user, with unauthenticated default access disabled. Production requires TLS with certificate and hostname verification for client and replication traffic, as specified by the Redis security rule.
- Use `rediss://`. For a private CA place its PEM bundle at `.secrets/redis-tls/ca.crt` and set `REDIS_CA_FILE=/run/redis-tls/ca.crt`. For a system-trusted CA, leave this variable empty. TLS certificate and hostname verification cannot be disabled. Mutual TLS client certificates are not configured by this example.
- Set `SHIFTER_CREDENTIALS_FILE` to the existing account TOML. Ensure application secret files and the CA are readable by container UID 10001, while restricting host access. HAProxy must be able to read its private keys. Never bake these files into images.

The least-privilege Redis ACL tested for application traffic permits `~daily:* ~ticket:* ~identity:* ~captcha:*` keys and commands `+get +set +ping +hello +select +client|setinfo +evalsha +script|load +exists +hset +pexpireat +hget +hincrby +hgetall +hdel +setex +getdel`. Apply this to a dedicated application user through your existing Redis administration process; do not replace operational or replication ACLs with this list.

Validate configuration, build, and launch **on the intended deployment host**:

```sh
docker compose --env-file .env.production -f compose.production.yaml config --quiet
docker compose --env-file .env.production -f compose.production.yaml run --rm --no-deps haproxy haproxy -c -f /usr/local/etc/haproxy/haproxy.cfg
docker compose --env-file .env.production -f compose.production.yaml up -d --build --wait
```

HAProxy rejects unknown hostnames, redirects HTTP to the gateway HTTPS hostname, and terminates TLS 1.2 or later. On `proxy.example.net`, `/api/*` routes to the session API; `/wisp/*` and runtime assets route to the gateways. The control-page example is not published by this production ingress. WebSockets use HTTP/1.1 with an eleven-minute idle tunnel timeout. The browser automatically chooses WSS. The SDK uses cookie-free bearer authentication and exact-origin CORS. HSTS is set on backend responses. Public `/health` and `/metrics` requests are denied; backend health checks remain internal. Access logs are disabled to avoid storing Wisp tickets.

Certificate renewal: have your certificate manager atomically replace the fullchain-plus-key `.pem` files in the mounted directory, validate with the same HAProxy command, then recreate HAProxy to load them:

```sh
docker compose --env-file .env.production -f compose.production.yaml up -d --no-deps --force-recreate haproxy
```

Recreating HAProxy interrupts active Wisp connections. Schedule renewal deployment accordingly. Production requires server-verified CAPTCHA and site-bound credentials; only synthetic test mode enables the legacy cookie API.

Use the shared SDK integration above on either allowed website. The production ingress serves the library and runtime on `proxy.example.net`; `/api/v1/*` routes to the API service. The API has a separate outbound network for Google verification and remains attached to private Redis.

Validate HTTPS locally with a disposable production-mode stack:

```sh
docker build -t shifter-web:https-check .
HTTPS_TEST_REDIS_TLS=1 node tests/https-deployment.mjs
```

The test uses disposable certificates and ACL secrets, the real production HAProxy configuration and application mode, and a private isolated Redis network with ACL/password authentication. The `HTTPS_TEST_REDIS_TLS=1` setting checks the encrypted Redis path required by production policy. It checks redirects, certificate trust, cookie-free bearer access, exact CORS, production legacy-API rejection, and rejection of foreign Origins, authenticated WSS, ticket reuse rejection, invalid Redis passwords/hostnames/CAs, unauthenticated Redis rejection, application connectivity, HAProxy isolation, and failure when quota storage stops. Only loopback ingress ports are published; Redis has none. Test containers and fixture credentials are removed afterward. Passing these checks does not establish browser compatibility or validate an existing production Redis server.

Configuration references: [HAProxy WebSocket support](https://www.haproxy.com/documentation/haproxy-configuration-tutorials/protocol-support/websocket/) and [Redis Rust 0.32.7 TLS features](https://docs.rs/crate/redis/0.32.7).

## Configuration reference

The example Compose environment supplies the following defaults. Customize the ignored `.env` and local Compose files as needed.

| Variable | Default | Meaning |
| --- | --- | --- |
| `SHIFTER_CREDENTIALS_FILE` | Mock fixture path in the example | Host-side path mounted as the live gateway secret |
| `SHIFTER_REGION` | `blr` | Explicit Shifter ingress region |
| `SESSION_SECONDS` | `86400` | Automatically renewing allowance period, 1–86400 seconds; use 86400 in production |
| `BYTE_LIMIT` | `10000000000` | 10 GB (decimal) combined destination payload per allowance period |
| `MAX_STREAMS` | `64` | Concurrent destination streams per Wisp connection; configuration maximum 128 |
| `STREAM_RATE` | `32` | New destination streams per second |
| `STREAM_BURST` | `64` | Redis token-bucket burst size |
| `CONNECT_TIMEOUT_SECONDS` | `15` | DNS plus authenticated upstream establishment timeout |
| `IDLE_TIMEOUT_SECONDS` | `15` | Destination-stream idle timeout |

Gateway admission waits up to 20 seconds for a concurrent stream slot and a Redis rate token. Active and waiting tasks together are bounded at twice `MAX_STREAMS`; overflow or timeout refuses only that stream. Rate-token checks serialize during bursts and deny access on Redis failure. The 15-second default idle timeout frees unused connections from earlier pages. A separate protocol-flood guard terminates a Wisp connection after more than 256 CONNECT packets within its one-second window, or more than 256 unconsumed CONNECTs in the mux admission backlog. Authorization, destination policy, expiry and byte accounting still apply.

These are new defaults and portable examples, not changes to an existing installation’s ignored `.env` or deployment files. Deployments that explicitly set 32/8/16/60 retain those values until operators update them. Validate capacity before adopting the new 64-stream, 32/s, 64-burst, 15-second idle settings.

These advanced settings are set in the local Compose environment or supplied when running the binary directly:

| Variable | Example/default | Meaning |
| --- | --- | --- |
| `APP_ENV` | `development`, `test`, or `production` | Production policy requires distinct HTTPS origins and private Redis with a named ACL user/password and verified TLS. The API requires real reCAPTCHA credentials; SDK identity is a site-bound bearer credential. |
| `ROLE` | `api` or `gateway` | Binary role |
| `REPLICA` | `api`, `gateway-a`, `gateway-b` | Operational identity for health/metrics |
| `LISTEN` | `0.0.0.0:3000` | Listener inside the container |
| `REDIS_URL` | `redis://redis:6379/` | Local shared session store; production policy requires private `rediss://` with named ACL credentials and verified TLS |
| `REDIS_URL_FILE` | `/run/secrets/redis_url` in production | Read the connection URL from a secret file; takes precedence over `REDIS_URL` |
| `REDIS_CA_FILE` | Empty (system trust) | Optional PEM CA bundle for private Redis TLS; hostname verification always remains enabled |
| `INTEGRATIONS` | Two production websites; localhost in development | JSON array of `{origin, site}` mappings (exact origins or `https://*.domain` wildcards) |
| `CONTROL_ORIGIN` | `http://localhost:8080` | Legacy synthetic-test origin and local default only |
| `RECAPTCHA_SITE_KEY` | Empty outside tests | Public standard v2 checkbox key; required in production |
| `RECAPTCHA_SECRET_FILE` | None | API-only mounted secret file; required in production |
| `CAPTCHA_PROVIDER` | `recaptcha` | `recaptcha`, `cap`, or the development pilot `cap-staging`; see [Cap](#cap-self-hosted-captcha) |
| `CAPTCHA_ACCEPT_BOTH` | `false` | `true` accepts reCAPTCHA and Cap tokens during a cutover; needs real reCAPTCHA credentials |
| `CAP_SITES_FILE` | None | API-only JSON file of `{origin, siteKey, secret}`, one per `INTEGRATIONS` origin; required with Cap |
| `CAP_VERIFY_URL` | `http://capd:3000` | Private base URL of the Cap service the API verifies tokens with |
| `CAP_PUBLIC_URL` | None | Public bare origin of the Cap widget and challenges; HTTPS in production |
| `CAP_STAGING_SITE_KEY` | None | Pilot site key for `CAPTCHA_PROVIDER=cap-staging` |
| `CAP_STAGING_SECRET_FILE` | None | API-only pilot secret file for `CAPTCHA_PROVIDER=cap-staging` |
| `RUNTIME_ORIGIN` | `http://localhost:8081` | Exact runtime/WebSocket origin |
| `CREDENTIALS_FILE` | `/run/secrets/shifter_credentials` | In-container credential path |
| `WEB_DIR` | `/app/web` in Docker | Static asset root |

Country availability is generated from the [Shifter session-manager weights](https://github.com/leftclick-io/session-manager/blob/master/config/weights.json). Sum only `shifter` leaf counts within each country in `locations`; include countries with a total **strictly greater than 250**. The current snapshot yields **54 countries**, which form `SHIFTER_POOL_COUNTRIES`. This is a weights-based snapshot, not a live availability check. A separate, hand-maintained `GLOBAL_POOL_COUNTRIES` list in `src/config.rs` adds 66 countries routed through the global pool, so 120 countries are selectable. The two lists must not overlap; the importer refuses to run when a newly eligible country is still listed in the global pool. Both the country API and gateway validation use the combined allowlist. Missing or unlisted countries are rejected; country targeting is never silently omitted.

The searchable country picker groups eligible locations into Tier 1, Tier 2, and Tier 3, with the US, UK, Canada, Germany, Italy, and France first. These are configurable product display priorities in `web/control/country-order.js`, independent of the IP-count eligibility filter. Filtering search results preserves that order, and future weights refreshes cannot replace it with alphabetical order. Countries not explicitly prioritized fall into Tier 3 alphabetically. The picker defaults to the United States and uses the Astro site’s existing circular SVG flags and country names. Flags appear in the selected value and every menu option, in both the landing page and browser toolbar. Keyboard users can search, move with arrow keys, select with Enter, and dismiss with Escape.

To refresh, obtain the latest weights JSON through authenticated GitHub access into an ignored location or outside the repository, then run:

```sh
node scripts/sync-countries.mjs /path/to/weights.json /path/to/Shifter-Astro
node --test tests/countries.test.mjs
```

The importer updates `SHIFTER_POOL_COUNTRIES` in `src/config.rs` and copies eligible flags from the Astro checkout. It does not copy provider weights, counts, or operational metadata into this repository. Rebuild the API and gateways together after refreshing the list. The boundary test excludes a country at exactly 250 and ensures other providers cannot make a country eligible.

The regional allowlist is `fra`, `ams`, `lon`, `nyc`, `tor`, `sgp`, `blr`, and `syd`. Only the BLR upstream was exercised in the initial live validation.

## Redis security rules

**Redis must run exclusively on private network addresses in every region. Public Redis endpoints and published Redis ports are prohibited.** This applies to primary/replica instances, Sentinel, and cluster management ports.

The permanent project rule is [Redis security rule](.cursor/rules/redis-security.mdc), referenced by [AGENTS.md](AGENTS.md). It applies to application, infrastructure, example configuration, and operational changes.

The local Compose example attaches Redis only to `session_state`, a bridge network with `internal: true` and `isolated` gateway mode for IPv4 and IPv6. The API and both gateways join that network and the separate default network. HAProxy and the synthetic destination stay off the state network. Redis publishes no host port, including loopback port mappings. Its `6379/tcp` image metadata in `docker compose ps` is not a published host listener; any `HOST:PORT->6379` mapping would violate the rule. Docker host administrators retain privileged access to container networks; this isolation does not defend against a compromised host or Docker administrator.

The explicit bridge mode is required: on the development device, `internal: true` alone still allowed a direct connection from HAProxy to Redis. With `isolated` mode, the deployed-container check confirms that the API and both gateways can use Redis while HAProxy cannot connect to its private port. Run this check on each deployment engine; do not remove the isolation options to work around an unsupported engine.

For an existing checkout, `scripts/configure.sh` preserves local files. Merge the network changes from `compose.example.yaml` into your ignored `compose.yaml`, then recreate this project’s containers and networks with `docker compose down` followed by your usual stack start command. Do not pass `--volumes`: the Redis data volume must survive. This interrupts active local browsing connections.

Production requirements:

- Private IPs and private DNS only; no public IP, public load balancer, public DNS endpoint, NAT/port forwarding, or host-network shortcut for Redis.
- Bind Redis only to private interfaces and necessary loopback addresses. Firewall/security groups deny access by default, allowing the regional API/gateways and explicitly approved private administration, monitoring, and replication peers.
- Require named ACL users with least-privilege key and command permissions; disable unauthenticated default access. Keep protected mode enabled.
- Require TLS with certificate and hostname verification for client and replication connections. Private networking and named ACL authorization remain mandatory.
- Keep credentials, ACL material, certificates, private keys, and actual regional configuration in secret storage or ignored local files. Do not log authenticated Redis URLs.
- Continue failing closed when authorization or quota storage is unavailable.

The local configuration uses unauthenticated Redis **only inside its isolated Docker state network in development/test mode**. Production policy requires a named ACL user and password on private Redis with verified TLS. The application also supports plaintext private connections, but that support does not satisfy the production TLS requirement. Redis TLS supports a private CA bundle. Startup rejects insecure TLS verification, default/missing ACL users, and Redis DNS resolving outside RFC1918/ULA space. Network isolation alone must not be described as complete production hardening.

Run the policy rejection checks and the deployed-container checks after networking changes:

```sh
node --test tests/redis-network-policy.test.mjs
node tests/configuration.mjs
```

The configuration check rejects Redis host port mappings, host networking, non-internal networks, missing isolated bridge modes, non-private assigned IPs, and unexpected state-network members. It also confirms application Redis access and requires a direct connection attempt from HAProxy to fail. These are local Docker checks; actual cloud firewall rules, private endpoint settings, ACLs, certificates, and regional replication access require deployment-specific verification.

These requirements follow the [Redis security guidance](https://redis.io/docs/latest/operate/oss_and_stack/management/security/) and [Docker Compose internal network configuration](https://docs.docker.com/reference/compose-file/networks/#internal), and [Docker isolated gateway mode](https://docs.docker.com/engine/network/port-publishing/#gateway-modes).

## Session lifecycle and limits

### Identity and daily allowance

The SDK persists a server-generated 256-bit opaque credential in the embedding website's first-party local storage, scoped to API origin and website ID. Redis stores only its SHA-256 hash and an anonymous visitor/site mapping, with a 30-day inactivity expiry refreshed by verified session creation, authenticated session reads and the active gateway lease. A renewing SDK session binds that identity to gateway authorization: missing or expired identities revoke forwarding rather than being recreated by a stale bearer token. An API 401 also tears down the browser runtime, including when Stop was requested. Requests omit cookies. The runtime receives only one-use tickets, never the persistent credential. Allowance session keys include both website ID and visitor ID.

Deleting storage or changing browser profiles can obtain another anonymous identity after CAPTCHA. This is not an unresettable per-person quota. Scripts trusted by the embedding website can access its storage, so that website's XSS protections remain important. A stopped session retains its credential and allowance. Legacy `shifter_dev` cookies are accepted only in `APP_ENV=test`.

On first session creation, Redis records the visitor’s country, SID, region, expiry, byte usage, limit, revision, and stopped state. The browsing window starts immediately, including time spent idle or stopped. The default period is a full 24 hours from creation, independent of UTC midnight. Redis advances the period boundary by whole periods and resets consumed bytes atomically when a read, lease check, ticket claim, recovery, stream admission or byte reservation reaches that boundary. Country, SID, revision, connection ownership and explicit Stop are preserved. Multiple elapsed periods produce one fresh allowance, without accumulating unused traffic.

The daily allowance is shared across streams and replicas. Reconnects, country changes, Stop, and resume do not reset time or byte usage. Session records remain for 30 days beyond the current boundary rather than disappearing when browsing stops. Exhaustion denies traffic until the next period; stopping does not disable or advance the period clock. Both directions share the same 10,000,000,000-byte budget.

Session keys use `daily:<site>:<visitor>:rolling`. On first access after upgrading, an existing record for the current UTC day migrates once into a fresh 24-hour period with the new limit, preserving already-consumed bytes and explicit Stop. Old authorization is revoked in the same transaction. Deploy all API/gateway instances together and refresh open tabs; the migration may reconnect old transports. New periods thereafter preserve healthy transports. Existing environment/Compose overrides must explicitly change to `SESSION_SECONDS=86400` and `BYTE_LIMIT=10000000000`; editing examples alone does not change an active deployment.

SDK 1.0.10 uses the additive `autoRenew` session field. At a zero countdown it keeps the runtime and polls for the authoritative next boundary; it never grants traffic locally. Legacy sessions without this field retain hard expiry. The UI displays HH:MM:SS and decimal GB. Stable-loader integrations update on page reload; pinned/copied releases need updating. The upstream `ttl-1800` sticky-IP setting is independent and unchanged: continuous browsing does not promise one residential IP for 24 hours.

### Connection authorization

1. The trusted UI requests a short-lived ticket from the session API.
2. The API creates a random ticket containing an immutable session snapshot and a 30-second TTL.
3. The trusted page sends the ticket to the runtime using exact-origin `postMessage` with source-window validation.
4. The runtime opens the authenticated Wisp WebSocket.
5. The gateway atomically consumes the ticket using Redis GETDEL, then atomically validates the session revision and claims its connection lease.
6. An active owner blocks another simultaneous connection for the same daily visitor record.
7. Backend checks renew the six-second lease approximately every second and verify expiry, revision, ownership, and available bytes.

A ticket cannot be reused. Country changes, revocation, and explicit reconnect revision changes invalidate previously issued tickets. The browser cannot supply an upstream SID, account, password, or host through the API.

### Forwarding quota

Before forwarding each chunk, a Redis script validates authorization and reserves up to 16 KiB from the shared allowance. Both directions count, including destination TLS traffic. Wisp/control framing is not destination payload. A failed write may conservatively consume its reservation; quotas do not depend on a delayed after-the-fact counter.

Storage errors fail authorization/forwarding closed. Existing connections are also monitored while idle. An interface countdown alone does not grant or revoke access.

### Country changes, Stop, and reconnect

Changing country revokes the old connection, generates a fresh SID, preserves the original allowance, and starts a clean proxied website context. Sites may require login again.

Stop revokes active access and requests website-state cleanup. Resuming uses the same daily time/byte budget and creates a new assignment after a stopped session.

Reload performs an explicit reconnect, retains country/SID/region/allowance, waits for the old connection lease to clear, and reloads the displayed address. Interrupted form submissions are not automatically replayed. Browser cookie retention across this reconnect still needs final acceptance testing.

Different SIDs represent independent assignment requests. They do not guarantee globally unique residential IPs. Even a sticky SID can receive a new IP when its residential peer disconnects or its upstream TTL expires.

## Browser integration and isolation

The embedding website supplies its UI. The runtime on a separate origin owns Scramjet, its service worker, bare-mux SharedWorker, libcurl, and a sandboxed destination iframe. No service worker is installed on either website by the SDK. Runtime and reset documents validate the configured parent origin, actual parent window, protocol version, and per-instance channel identifier. Unknown or stale messages are ignored. `frame-ancestors` limits browser embedding to self and configured websites.

The integration does not require site-wide COOP/COEP headers. The pinned Scramjet version runs with synchronous XHR disabled. Destination features requiring cross-origin isolation or SharedArrayBuffer are not supported in this mode. Browser service-worker, SharedWorker, WASM, and third-party storage restrictions can still affect compatibility; the SDK reports initialization errors/timeouts. It cannot override a website's restrictive CSP. Allow the SDK script/module origin, API connect origin, runtime frame origin, and Google's reCAPTCHA script/frame/connect resources as appropriate to that website's policy. Use CSP nonces for injected scripts/styles when required.

The runtime clears its local/session storage, service-worker registrations, caches, and IndexedDB contents on reset. Stop removes the engine frame before running reset in an independent offscreen iframe, so a website hiding its viewport cannot interrupt cleanup. Runtime/reset assets bypass the service worker’s engine configuration read, allowing reset to finish after storage is cleared. Stop waits for acknowledgement; a cleanup failure is surfaced. Cleanup is not forensic erasure. Server revocation and quotas remain effective when browser cleanup fails. Runtime cookies and emulated destination origins still need adversarial review: rewriting does not provide browser-enforced origin isolation between every proxied destination. No persistent SDK credential is stored at the runtime origin.

## API reference

All SDK API calls use `/api/v1`. Send the embedding site's exact `Origin`; authenticated routes additionally require `Authorization: Bearer <credential>`. Browsers omit Origin on same-origin GETs: these are accepted only with same-origin Fetch Metadata and a matching configured Host. Credentialed CORS is not used. JSON requests have a 16 KiB body limit; CAPTCHA response tokens have an 8 KiB field limit.

| Route | Body | Result |
| --- | --- | --- |
| `GET /api/v1/config` | None | Countries, site ID, runtime origin, public CAPTCHA site key and provider (`recaptcha` or `cap`, plus `capEndpoint` and `capAssets` for Cap; `?captcha=cap` declares Cap support), protocol version |
| `POST /api/v1/sessions` | `{country, captchaToken}` | `{session, credential}`; credential returned only for a new identity |
| `GET /api/v1/session` | None | Current allowance and status |
| `POST /api/v1/session/tickets` | None | One-use ticket, session revision, 30-second TTL, runtime origin |
| `POST /api/v1/session/country` | `{country}` | Updated assignment; allowance retained |
| `POST /api/v1/session/reconnect` | None | Old connection revision revoked |
| `POST /api/v1/session/recover` | `{revision, url, reason}` | Bounded recovery; reason is `websocket` or `upstream`; returns `{status, retryAfterMs}` |
| `DELETE /api/v1/session` | None | Stopped access |

Public session fields are `country`, `status`, `serverTime`, `expiresAt`, `remainingBytes`, `byteLimit`, and `connected`. Times are Unix milliseconds; upstream credentials/SID are private. Session status is `active`, `stopped`, `expired`, or `exhausted`.

Error responses use `{code, error}`. Codes include `ORIGIN_DENIED`, `AUTH_REQUIRED`, `NO_SESSION`, `INVALID_INPUT`, `INVALID_COUNTRY`, `CAPTCHA_REQUIRED`, `CAPTCHA_REJECTED`, `CAPTCHA_UNAVAILABLE`, `SESSION_ENDED`, `RECOVERY_UNAVAILABLE`, and `STORAGE_UNAVAILABLE`. Verification failures never silently mint another credential. An invalid saved credential returns 401; the SDK discards it and the visitor retries Search with a new challenge.

The runtime keeps `/wisp/?ticket=...` and `/wisp/<ticket>/` WebSocket routes. Only its exact Origin can redeem tickets. Forged/reused/expired tickets, unavailable sessions, ownership conflicts, regional mismatches, and Redis failures deny access. `/settings` exposes only allowed parent origins and protocol versions. `/health` and `/metrics` stay internal at the production ingress.

The old `/api/*` cookie endpoints are available only for isolated synthetic transport regression tests. They are absent in production and development.

## Gateway forwarding and destination policy

The gateway uses Tokio and pinned `wisp-mux` components for framing and multiplexing. It does not implement a second browser or replay website requests on the server.

For each destination stream, the gateway:

1. Checks stream type, concurrent-stream admission, and the shared rate bucket.
2. Allows only TCP destination ports 80 and 443; UDP is rejected.
3. Resolves the requested hostname locally, validates the returned addresses, and rejects blocked destinations.
4. Constructs the Shifter username using the immutable authorized session context.
5. Authenticates with SOCKS5 to the explicit regional Shifter endpoint.
6. Requests the validated destination IP through that proxy.
7. Forwards bytes while enforcing quota, idle timeout, expiry, and revocation.

The username format is:

```text
customer-<account>-country-<country>-strict-true-sid-<128-bit-random-hex>-ttl-1800[-pool-shifter]
```

The final `pool-shifter` flag restricts upstream assignments to the Shifter pool. The gateway adds it server-side for `SHIFTER_POOL_COUNTRIES` and omits it for `GLOBAL_POOL_COUNTRIES`, which use the global pool. Visitors cannot choose or override the pool; it follows from the country.

Account syntax and SOCKS5 credential lengths are validated. Authentication failures do not trigger a direct-connect fallback. Authenticated upstream sockets are not shared between sessions.

The destination policy rejects private/reserved IPv4/IPv6 ranges, loopback, link-local, multicast, mapped/translation ranges, local/internal names, Shifter infrastructure hostnames, and the configured upstream’s resolved addresses. DNS answers containing a blocked address are rejected rather than selecting a different answer. Connecting to the validated IP prevents a second, unchecked destination DNS lookup by the upstream proxy.

The destination’s original TLS hostname remains available to the browser transport. The live Node TLS smoke test separately checked opaque TLS forwarding with hostname/certificate verification enabled; it does not validate production frontend certificates or browser-wide compatibility.

The reserved `fixture.test`, `second.test`, and `failed-upstream.test` mappings exist only in test mode. The synthetic SOCKS server serves fixture responses or a deliberate SOCKS failure without opening destination Internet connections.

## HAProxy, regions, and recovery

Local HAProxy runs in TCP mode; the production example terminates HTTPS in HTTP mode. Both use `leastconn`, backend health checks, Docker DNS resolution, and an eleven-minute connection/tunnel idle timeout. A gateway sends periodic WebSocket pings. Backend enforcement renews the allowance period without disconnecting healthy transports and denies access on traffic exhaustion, Stop, identity loss or invalid authorization.

**HAProxy balances connections, not individual requests inside a Wisp connection.** An established WebSocket remains attached to one replica. Independent visitors and later reconnects may select different replicas.

If a replica stops, in-flight requests can fail. SDK 1.0.2 automatically reconnects eligible failed GET document loads within its retry budget; unsafe submissions and exhausted retries require user action. The surviving replica reads shared Redis state and preserves the session’s country, SID, region, and remaining allowance. A crashed replica’s lease may take up to six seconds to expire, in addition to health-check/routing recovery time.

The production design should place a regional HAProxy in front of healthy replicas in that same region. Each replica should use the corresponding explicit Shifter regional hostname. Geographic/latency-aware DNS can select a nearby healthy ingress region; it cannot guarantee the nearest server for every visitor.

The gateway binds sessions to their assigned region and rejects a region mismatch. Cross-region recovery that preserves allowance while creating a fresh residential assignment is not implemented. It must not silently promise IP continuity across regions.

## Testing and validation

### Continuous integration

`.github/workflows/ci.yml` is the merge gate. It runs on the shared self-hosted CI pool (CI-SelfHosted servers; GitHub-hosted runners are never used) as one job, `tier1`, on one fresh server per run: `[self-hosted, ci-8cpu]`, or the size a manual run picks. Its step "Checks and tests in parallel" starts every part at the same time through `.github/scripts/ci-run.sh` (parts runner: `.github/scripts/ci-parts.sh`). Each part has its own log; the job summary shows the parts table (result and seconds per part), and the log of every failed part is printed in its own group. A part that is killed fails the run as "no result". Each run checks the pull request's own head commit.

| Part | Command | Runs when |
| --- | --- | --- |
| `policy` | `bash .github/scripts/repo-policy.sh` | always |
| `docs` | `python3 scripts/render-readme.py`, then `git diff --exit-code -- docs/readme.html docs/engineering.html`, in its own worktree | always |
| `actionlint` | actionlint 1.7.12 (pinned, checksum-verified download), all workflows | always |
| `fmt` | `cargo fmt --check` | Rust inputs changed |
| `clippy` | `cargo clippy --all-targets --locked --target-dir target/clippy -- -D warnings` | Rust inputs changed |
| `rust-test` | the Redis image (`.github/ciod/prefetch.sh`, then `docker load`), then `sh tests/allowance-redis.sh cargo nextest run --locked --profile ci` (or `full`) `--target-dir target/test --run-ignored all` | Rust inputs changed |
| `npm-ci` | `npm ci --ignore-scripts --no-audit --no-fund --prefer-offline` | not documentation only |
| `node-test` | `node --test --test-timeout=90000 tests/*.test.mjs` (plus `tests/slow/*.test.mjs` in full mode), after `npm-ci` | not documentation only |
| `vendor` | `node scripts/vendor.mjs`, after `node-test` (it rewrites `web/runtime/vendor/`, which the tests read) | not documentation only |
| `npm-audit` | `npm audit --audit-level=high --package-lock-only` | pull requests that change package files or `.github/`, and manual runs |

Before the parts, the job checks that `rust-toolchain.toml` (Rust 1.94.1 with rustfmt and clippy) names the version of the Dockerfile's `FROM rust:<version>-` build stage, so change both together, and that Node is major 24, as in the Dockerfile's web stage. The CI server image pre-installs the toolchain `rust-toolchain.toml` names. Rust builds share the pool's sccache; build folders are set with `--target-dir`, never with a `CARGO_*` variable, which sccache would put into its cache key.

Triggers and modes:

- **Pull requests** (opened, synchronized, reopened, marked ready) run in fast mode. A draft gets no `tier1` result (its job is named `tier1 (skipped on drafts)`); marking it ready runs `tier1`.
- **Merge queue** groups (`merge_group`) run in full mode: GitHub tests each pull request together with `main` before it merges.
- **Every 6 hours** (`0 */6 * * *`) a scheduled run tests `main` in full mode. When it is not green, the `report` job opens one issue, "Scheduled full CI run failed on main" (`.github/scripts/report-red.sh`; it adds nothing when that issue is already open). No other event runs `report`.
- **Manual runs** (`workflow_dispatch`) run in full mode, with the server size (`ci-8cpu`, `ci-16cpu` or `ci-32cpu`) as input.
- Pushes to `main` run nothing: `main` only ever receives what the merge queue tested.

A pull request runs only the parts its changed files need (`.github/scripts/changed-scope.sh`). One that changes only documentation (`docs/`, `.cursor/`, README.md, ENGINEERING.md, AGENTS.md, LICENSE and the documentation scripts) still reports `tier1`; it runs `policy`, `docs` and `actionlint`, and the summary names the rule that skipped each other part. The Node parts run for any other change, the Rust parts when `src/`, `.cargo/`, the Cargo files, the toolchain file or the Dockerfile change, and everything runs when `.github/` changes. The merge queue, the 6-hour run and manual runs run every part except as noted for `npm-audit`.

`npm-audit` runs on pull requests that change `package.json`, `package-lock.json` or `.github/`, and on manual runs. The merge queue and the 6-hour run leave it out, so a newly published advisory never stops merges; `maestro-nightly` audits the dependencies every night instead.

Slow tests and the 90-second rule: pull requests leave out Rust tests whose name starts with `slow_` and JavaScript test files under `tests/slow/`; the merge queue, the 6-hour run and manual runs include them. In every mode a test that runs 90 seconds fails the run (nextest `slow-timeout` in `.config/nextest.toml`, `node --test-timeout` and the "CI time" step, `.github/scripts/ci-timing.py`), and a test over 60 seconds gets a warning to mark it slow. Tests are never retried (`retries = 0`); a flaky test gets its own issue. The "CI time" step adds the test counts and the slowest tests to the job summary, and the run keeps them with the JUnit files as the `ci-timing` artifact for 90 days.

Merging: pull requests merge only through the merge queue, as squash commits. The required checks are `tier1`, `maestro-policy`, `maestro/review` and `maestro/qa`, enforced for administrators too.

Server size and times: `ci-8cpu` is the smallest size whose measured runs all keep the parts step under 90 seconds and the job under 4 minutes. Measured with a warm cache (three manual runs per size, November 2026): on `ci-8cpu` the parts step takes 22–24 seconds and the job 33–34 seconds, with sccache at 100% and about $0.002 per run; `ci-16cpu` takes 13–15 seconds and `ci-32cpu` 9–11 seconds for the parts step, at 1.3 to 2.4 times the cost. Getting a fresh server takes about 90–115 seconds before the job starts, whatever the size; the slowest test takes under 3 seconds.

CI runs the 11 real-Redis store tests (`src/store_tests.rs`) in `rust-test`: `tests/allowance-redis.sh` starts Redis on the server's rootless Docker with `--pull never`, `--network none`, a Unix socket in a temporary folder and no published port, runs nextest with `REDIS_TEST_URL` set and removes the container afterwards, also when tests fail. The image is the `redis:7.4-alpine` index digest pinned in `tests/redis-image.sh`, and a test run never reaches a registry for it. The nightly CI server image build runs the repository's hook `.github/ciod/prefetch.sh`, which downloads the linux/amd64 image through the registry API (Docker Hub, or `public.ecr.aws` with the same digests when Docker Hub fails; one attempt each), checks every part against its sha256 digest and stores it as an OCI archive in the runner's cache. `rust-test` runs the same hook first: on a prefetched image it does nothing, and on a server image built without the hook it downloads the image once, with a warning. It then loads the archive with `docker load`. The job summary says `redis image: prefetched` or `redis image: installed now`. A failed download, a digest mismatch, a failed load or a Redis that does not start fails the part; nothing is retried. Mark a Rust test `#[ignore]` only when it needs `REDIS_TEST_URL`; CI runs every ignored test (`--run-ignored all`), so `#[ignore]` never hides a test from CI.

CI does not run the Docker stack tests (`integration.mjs`, `limits.mjs`, `load.mjs`, `failover.mjs`, `configuration.mjs` and the other stack scripts), the browser tests, the credential scan or the live smoke tests: they need a running stack with Chrome, or private credentials. Run them locally as described below. The CI server refuses pull requests from forks or from anyone but the repository owner, before any step runs.

Local equivalents of the CI commands:

```sh
bash .github/scripts/repo-policy.sh
python3 scripts/render-readme.py && git diff --exit-code -- docs/readme.html docs/engineering.html
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
sh tests/allowance-redis.sh cargo nextest run --locked --profile ci --run-ignored all   # Linux Docker
npm ci --ignore-scripts
node --test tests/*.test.mjs
node scripts/vendor.mjs
npm audit --audit-level=high --package-lock-only
```

### Install host-side test dependencies

```sh
npm ci --ignore-scripts
sh scripts/stack.sh mock
```

The Docker asset build runs the vendoring script itself. To populate local generated assets for inspection:

```sh
npm run vendor
```

Generated vendor files are ignored by Git and excluded from the input Docker build context.

### Mock and code checks

```sh
node tests/integration.mjs
node tests/limits.mjs
node tests/load.mjs
node tests/failover.mjs
node --test tests/redis-network-policy.test.mjs
node tests/configuration.mjs
sh tests/allowance-redis.sh  # Linux Docker: private Redis Unix socket; no published ports
cargo test --locked
cargo clippy --all-targets -- -D warnings
npm audit --audit-level=high
```

| Check | Coverage |
| --- | --- |
| `integration.mjs` | Country validation, Origin checks, forged/reused tickets, per-visitor country/SID isolation, one active connection, malformed Wisp, forbidden destinations/ports/UDP, reconnect context, country revocation, synthetic form response, shared byte cap, expiry, Stop/resume allowance |
| `limits.mjs` | Ticket TTL/expiry, outstanding ticket revocation, unauthorized country changes, paced connection bursts, queued navigation, configured concurrency cap, bounded overflow, idle retirement and CONNECT flood protection |
| `load.mjs` | 10, 100, 500, and 1,000 simultaneous mock sessions; two 128 KiB requests per session; errors, latency percentiles, throughput, replica counts, sampled Docker CPU/memory |
| `failover.mjs` | Different countries on one replica, replica failure/recovery with preserved SID/allowance, Redis outage and fail-closed behavior |
| `configuration.mjs` | Production-mode rejection, read-only gateway secret mounts, loopback-only application listeners, private/internal Redis with no published ports, isolated bridge modes, restricted network membership, working application access, and blocked HAProxy access |
| `redis-network-policy.test.mjs` | Rejection of published Redis ports, host networking, non-internal networks, missing isolated bridge modes, public addresses, and unauthorized network members |
| Rust unit tests | Destination policy, configuration and public assets; `allowance-redis.sh` adds real-Redis renewal, concurrent charging, migration, lease/revision/Stop and 64-bit quota checks |

Load tests refuse live mode. Failover tests deliberately stop/start gateways and pause/unpause Redis. Use a dedicated local test stack and do not run those tests while using the browsing UI. The scripts restore stopped services in cleanup paths, but inspect the stack after any externally interrupted test.

Results are written under ignored `artifacts/`. They can contain local resource information, synthetic identifiers, or live IP addresses; do not commit the raw results.

To change mock load stages:

```sh
LOAD_STAGES=10,100,500,1000 node tests/load.mjs
```

These are short synthetic bursts, not production capacity measurements or a sustained saturation benchmark. Docker CPU samples may include setup or idle periods, and browser JavaScript execution is outside this server load test.

### Reset synthetic browsing state

```sh
node tests/reset-mock.mjs
```

This command refuses live mode and clears only this project’s mock Redis DB 1. It allows a new fixture run after the daily window ends. Normal user flows do not reset the daily allowance.

### Explicit live smoke checks

After configuring a real private credential file:

```sh
sh scripts/stack.sh live
node tests/live-smoke.mjs
node tests/live-tls.mjs
```

Set `IP_CHECK_HOST` to your real IP-information endpoint before running live smoke checks (and `IP_CHECK_PATH` if its path differs from `/json`). The country test checks US and DE using that endpoint, with three samples per country including a Wisp reconnect. The TLS test fetches `https://example.com` through the Wisp/Shifter path with Node certificate verification enabled.

The scripts inspect existing usage in the dedicated live-development Redis DB 0 and reserve bounded per-visitor quotas within a cumulative **20 MiB** test ceiling. Run them serially on a dedicated stack. This is test accounting, not a global production billing limiter; unrelated concurrent visitors or simultaneous test runners are outside that cumulative-test calculation. Do not clear DB 0 to bypass the smoke-test cap.

Live smoke scripts print observed IP addresses and store them in ignored artifacts. No upstream credentials should appear in their output.

### Credential scan

```sh
# Requires .env to reference the real private credential file and Python 3.11+.
python3 tests/secret-scan.py
```

The local scan compares exact upstream account/password and configured local CAPTCHA secret values against source, generated assets, test evidence, application/HAProxy logs, image metadata/history, and the final image filesystem without printing those values. It supplements review; it does not prove the absence of every possible secret or replace a staged-file audit.

### Shared SDK validation

```sh
npm test
cargo test
node scripts/build-sdk.mjs
docker build -t shifter-web:sdk-check .
node tests/run-sdk-tests.mjs --browser --downloads --mobile-compat --legacy-api-compat  # Requires local Chrome; omit browser flags for backend checks only
HTTPS_TEST_IMAGE=shifter-web:sdk-check HTTPS_TEST_REDIS_TLS=1 node tests/https-deployment.mjs
```

The SDK runner creates a separate disposable local project on loopback ports 8180/8181, runs the origin/CAPTCHA/identity/cache checks, transport/quota integration tests, stream admission checks, and Redis network-policy checks, then removes that project. It never rewrites the developer's active configuration. `--browser` additionally exercises a forced Chrome renderer crash and cross-origin navigation recovery before cleanup. `--keep` retains it for further browser checks and writes its cleanup context under ignored `artifacts/`.

`--downloads` also runs real Chrome download checks against harmless local fixtures. An unsandboxed localhost control must save every format before the proxy checks run; the harness allows downloads and records Chrome download events. Checks cover attachments, mislabelled executable/archive URLs, extensionless files, redirects, POST, Range, download attributes, Blob/data URLs, nested srcdoc frames, direct proxied URLs and removal of both iframe sandbox attributes. After starting a retained local stack (`node tests/run-sdk-tests.mjs --keep`), run `node tests/browser-recovery.mjs --same-site-downloads` to require direct top-level navigation with an active worker and transport, including unsupported media MIME denials. Both browser modes test JavaScript Fetch/XHR loaders and attachment rejection. Bodies are inert text regardless of their filename or MIME label, not real executable or media samples. Download files, fixture servers and the disposable browser profile are removed after the run. Results are recorded under ignored `artifacts/`. Run `node tests/browser-download-notice.mjs` to preview the actual 403 notice and its CSP on localhost without a proxy account or Docker stack. It saves desktop/mobile screenshots under `artifacts/` and checks narrow layouts, script blocking, and the absence of external requests.

Recovery tests cover hidden error documents, worker capability validation, website HTTP-error passthrough, POST safety, stale frames, retry limits, Stop/destruction cancellation, gateway-attested SID rotation, concurrent recovery, and unchanged quota/expiry. The TLS fixture also exercises recovery under the production Redis ACL and verifies that storage loss denies recovery. Unit runtime tests use a simulated DOM/service-worker bridge. `node tests/browser-recovery.mjs` also runs local system Chrome in a disposable profile against the stack kept by `tests/run-sdk-tests.mjs --keep`: it crashes the cross-site runtime renderer with CDP, verifies automatic recovery and persisted state, and exercises the worker error document under a cross-origin embed. It never opens the person’s normal browser profile.

Local live US investigation used an explicitly approved 10 GB cumulative ceiling on a separate, quota-bounded stack; this does not change the default 20 MiB smoke-test ceiling. Epoxy response-body failures and a Chrome compositor crash were reproduced separately. Production gateway throttling was not established as their cause. Live acceptance results are recorded below; synthetic tests alone do not establish destination compatibility.

Live acceptance on 2026-10-08 used system Chrome 155 in disposable visible profiles, a cross-origin local embed, the final runtime assets, and real US residential forwarding. No browser feature flags or injected test workaround were used for acceptance.

| Scenario | Observed result |
| --- | --- |
| Example → Wikipedia → BBC.com → YouTube | Full YouTube interface; the entire 19-second video played; stable through the 90-second observation |
| BBC.co.uk → wait 75 seconds → YouTube | BBC images rendered; full YouTube interface and the entire 19-second video played |
| YouTube as the first page | Full interface and buffered video; a normal Play click produced 11 seconds of playback |
| Return to Example.com | Loaded after each run; repeated sequence, delayed sequence and fresh-page checks retained country/expiry and the declining byte allowance |

There were no renderer crashes in these acceptance runs and no failed YouTube application scripts in the successful playback runs. Some media fetches returned errors while YouTube successfully used another media response. Separate exits returned a Google traffic challenge or YouTube sign-in prompt; those are recorded as destination restrictions, not playback passes. The changes were validated locally; deployment and acceptance on the actual embedding websites remain separate steps.

Unit tests cover modal cancellation, concurrent clicks, errors, bearer requests, stale messages, storage denial, cleanup, and Google challenge focus handling. The TLS fixture seeds a verified synthetic identity directly in its private Redis for WSS testing; it does not claim to solve a real CAPTCHA or expose a production bypass. Real credentials are never used by synthetic tests. Local browser checks exercised the branded and minimal UIs on different local site origins, mobile and desktop browsing, cancellation, and Stop/cleanup. Google’s live widget script was unavailable in that browser session; synthetic verification was used for successful session flows. Real Google challenge acceptance on the two production websites remains outstanding.

### Validation status at the initial implementation

- Twenty-two backend integration, limit, and outage checks passed.
- The 1,000-session mock stage completed 2,000 requests with zero errors and distributed connections across both gateways.
- Live US/DE targeting and sampled sticky behavior passed through the BLR endpoint.
- Node TLS forwarding with certificate verification passed.
- Total recorded live validation traffic was 19,314 destination bytes, including an initial incomplete test-client attempt.
- The destination-policy Rust unit test, Clippy, dependency audit, configuration checks, and exact-value credential scan passed at the time of validation.
- Embedded fixture HTML/JavaScript, a synthetic login, and subsequent link navigation were observed in the browser.
- Final browser idle stability, Back/Forward, full redirect/cookie separation, reconnect cookie retention, and Stop/country/expiry cleanup remain pending.

Raw local reports, live IPs, and workstation-specific evidence are intentionally not published in this repository. Rerun the included checks to produce evidence for your checkout and device. The summary above is a historical observation, not a promise that future dependency or environment changes will pass.

### Remaining manual browser acceptance

1. Start the mock stack, open the trusted page, and browse `http://fixture.test/`.
2. Confirm the JavaScript country message and submit the synthetic username form.
3. Follow Next page, then use Back and Forward; confirm navigation and login state.
4. Leave the page idle for at least one minute, then navigate again and check connection stability.
5. Verify Redirect, visit Second origin, and confirm that the first origin’s login does not appear there.
6. Return to the first origin and confirm its login remains; use Reload and check reconnect cookie retention.
7. Change country and confirm a fresh website context with the original allowance retained.
8. Stop and resume; confirm website state is cleared while time and byte usage remain shared.
9. Expire a session while traffic is active; verify both backend closure and the VPN informational state.
10. Interrupt/reload the tab and check next-load cleanup. Perform any additional public-site browser tests under a separately bounded live test budget.

## Operations and troubleshooting

### Inspect the local services

```sh
docker compose ps
docker compose logs --tail 50 api gateway-a gateway-b haproxy
curl -fsS http://localhost:8080/health
curl -fsS http://localhost:8081/health
```

The runtime listener balances independent HTTP connections as well as WebSocket connections, so repeated health requests can report different replicas. Metrics contain counters, not destination URLs or visitor labels. There is intentionally no request URL/access logging; adding it could expose tickets and browsing history.

### Common issues

| Symptom | Checks and action |
| --- | --- |
| Compose cannot find local configuration | Run `sh scripts/configure.sh`. It copies examples only when local files are missing. |
| Live secret cannot be read | Check the ignored `.env` path, TOML schema, and UID 10001 mount readability. Do not put the secret in an image or template. |
| API denies a request Origin | Use `http://localhost:8080` for controls and preserve the configured runtime origin. Update both settings together if changing origins. |
| A second tab cannot connect | One connection is allowed per visitor. Stop the other session or use explicit reconnect and wait for lease cleanup. |
| Reconnect is briefly denied after a crash | Allow the six-second lease and HAProxy health checks to converge. The same country/SID/allowance should be retained. |
| Daily allowance ended | This is expected after expiry/exhaustion. Reconnect and country changes must not reset it. Reset DB 1 only for synthetic tests. |
| Fixture hostname fails in live mode | Fixture mappings are test-only. Start the mock profile for fixture checks. |
| Redis is paused after interrupted outage testing | Inspect the project, then use `docker compose unpause redis` and `docker compose start gateway-a gateway-b`. |
| Runtime cannot initialize | Check service worker, SharedWorker, WebAssembly support, exact origins, and generated asset availability. |
| Browser loses the connection or a website fails | This remains an open compatibility/regression area. Use explicit Reload; do not automatically replay form submissions. |
| Template changes do not appear locally | Bootstrap preserves local copies. Compare the example with the ignored local file and apply the change yourself. |

Redis uses an AOF-backed named volume and a no-eviction memory policy in the example. `stack.sh down` preserves that volume. Deleting it removes the local allowance ledger. Redis high availability, backup/restore policy, crash-durability guarantees, and production observability remain deployment work.

Production uses server-verified CAPTCHA and anonymous bearer identity. Clearing first-party storage can still reset anonymous identity; verified per-person identity and stronger abuse controls are separate work.

## Project layout

```text
.github/
  workflows/ci.yml            Merge-gate CI: one self-hosted server per run, parts in parallel
  scripts/                    CI change scope, repository policy, parts runner, test timing, red-run issue, pinned tools
src/
  main.rs                     Role selection, routing, headers, process setup
  config.rs                   Validated settings and server-side credential loading
  api.rs                      Session API, trusted controls, health and metrics
  store.rs                    Redis session state, tickets, leases and quotas
  relay.rs                    Wisp adapter, admission, destination policy and SOCKS5
web/
  control/                    Shifter UI adapter and minimal integration example
  sdk/                        SDK source, stable loader, immutable release assets
  runtime/                    Scramjet setup, service worker and state cleanup
scripts/
  configure.sh                Create missing ignored local files from examples
  stack.sh                    Local mock/live/down lifecycle
  vendor.mjs                  Copy locked browser dependencies into generated assets
  render-readme.py            Produce self-contained HTML documentation
examples/
  shifter-credentials.example.toml  Placeholder live-account schema
deploy/
  haproxy.example.cfg         Portable TCP balancer template
tests/
  fixtures/                   Synthetic SOCKS5/destination and mock credential example
  client.mjs                  Wisp protocol client and TLS tunnel helper
  integration.mjs             Core authorization, isolation, quota and expiry checks
  limits.mjs                  Ticket and stream-admission checks
  load.mjs                    Increasing-concurrency mock benchmark
  failover.mjs                Gateway/Redis outage checks
  configuration.mjs           Deployment-default assertions
  live-smoke.mjs              Bounded real country/sticky-IP checks
  live-tls.mjs                Bounded real TLS-forwarding check
  reset-mock.mjs              Reset only isolated mock data
  secret-scan.py              Local exact-value credential scan
compose.example.yaml          Portable development stack example
compose.test.example.yaml     Synthetic test-profile example
Dockerfile                    Multi-stage source/asset build, non-root runtime
Cargo.toml / Cargo.lock        Rust dependencies
package.json / package-lock.json  Browser and test dependencies
README.md                     Product overview and quickstart
ENGINEERING.md                Detailed engineering documentation
docs/readme.html              Offline README
docs/engineering.html         Offline engineering guide
```

Local-only configuration, artifacts, generated dependencies, and pre-existing research documents are omitted from this layout because they are not repository deliverables.

## Dependencies and reproducibility

| Component | Pin |
| --- | --- |
| Scramjet | Release tarball `1.1.0`, locked in `package-lock.json` |
| bare-mux | `2.1.9` |
| libcurl transport | `1.5.2` (bundled libcurl.js `0.7.4`) |
| Public Suffix List | `2026-10-07_07-28-19_UTC`, commit `3929462652695bad04f0a27afb600974014a3c8b` |
| wisp-mux | epoxy-tls Git revision `0c11678d72a636c3a4bc723db87e03e7b888eaf9` |
| Node build stage | Node 24 image pinned by digest |
| Rust build stage | Rust 1.94.1 image pinned by digest |
| HAProxy / Redis / fixture Python | Example image tags plus immutable digests |

Use `npm ci --ignore-scripts` and Cargo’s `--locked` mode. The Docker build follows those locked inputs and generates browser assets during the build. Container digests and lockfiles improve repeatability; this is not a claim of fully bit-for-bit reproducible images, since operating-system packages are installed during the build.

Review transport/runtime compatibility when updating dependencies. Their contracts, browser isolation behavior, service-worker caching, and Wisp protocol behavior matter as much as version numbers. The pinned versions and known browser gaps need review before any public rollout.

Refresh `web/runtime/public-suffix-list.dat` from the [official Public Suffix List](https://publicsuffix.org/list/public_suffix_list.dat) when maintaining runtime dependencies. Keep its version, commit, and MPL-2.0 license header, update the pin above, run `node scripts/vendor.mjs` to renew its compressed copy, and run the runtime-data and browser tests. This snapshot uses the pinned Scramjet v1 IndexedDB schema; review that contract when upgrading the engine.

Regenerate the standalone README after editing Markdown:

```sh
python3 scripts/render-readme.py
```

The HTML file embeds its styling, has no CDN dependencies, and opens without a development server.

This repository does not grant a blanket license for third-party components. Upstream licenses, including AGPL terms for relevant proxy components, remain applicable. Review their obligations before distributing or hosting a modified public service.

## Production work still required

- Complete the pending browser acceptance procedure and investigate any remaining idle/navigation failures.
- Validate representative public websites and supported authentication flows; define a compatibility policy.
- Provision the real v2 CAPTCHA key/secret and register both domains; verify real Google challenge acceptance on both websites. Consider stronger identity and abuse monitoring if anonymous quotas are insufficient.
- Add broader service-level admission controls, operational resource limits, and sustained load testing.
- Review engine isolation and escape risks for the requested original-site integration: controls at the configured Shifter origin and the runtime at `proxy.example.net` are distinct origins; evaluate the actual deployment domains.
- Provision real-domain certificates and renewal on the deployment host using the HTTPS/WSS example below; complete browser acceptance against those domains.
- Verify the existing production Redis deployment against the rules above: private endpoints, named ACL users, and network access restrictions; verify TLS certificates and hostnames for client and replication connections. Client ACL/TLS support is implemented and covered by local integration checks.
- Establish regional Redis/state availability and an explicit cross-region recovery protocol that preserves allowance but rotates residential assignment.
- Deploy regional HAProxy/gateway groups and geographic/latency-aware DNS, with health-aware routing.
- Add production telemetry that protects browsing privacy and excludes credentials, connection tickets, and destination URLs.
- Configure a real VPN download destination and final expired-session UX.

The HTTPS implementation and tests run locally. Production DNS changes, certificate issuance, and execution on a deployment host are separate operational steps; no remote deployment was performed.

References: [Scramjet](https://github.com/MercuryWorkshop/scramjet), [libcurl transport](https://github.com/MercuryWorkshop/libcurl-transport), [Wisp gateway library](https://github.com/MercuryWorkshop/epoxy-tls), [HAProxy TCP configuration](https://www.haproxy.com/documentation/haproxy-configuration-tutorials/protocol-support/tcp/), [Shifter gateway and regions](https://shifter.io/docs/products/residential-proxies/gateway-and-auth/), [Shifter geo-targeting](https://shifter.io/docs/products/residential-proxies/geo-targeting/), and [Shifter sessions](https://shifter.io/docs/products/residential-proxies/sessions/).

## License

The project code is available under the [MIT License](LICENSE). Third-party dependencies, fonts, and assets retain their own licenses.
