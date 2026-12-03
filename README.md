![Laravel Rust Trustpilot](banners/laravel-rust-trustpilot.png)

# Laravel Rust Trustpilot

[![Release](https://img.shields.io/github/v/release/jeffersongoncalves/laravel-rust-trustpilot?style=flat-square)](https://github.com/jeffersongoncalves/laravel-rust-trustpilot/releases)
[![Tests](https://img.shields.io/github/actions/workflow/status/jeffersongoncalves/laravel-rust-trustpilot/tests.yml?branch=main&label=tests&style=flat-square)](https://github.com/jeffersongoncalves/laravel-rust-trustpilot/actions/workflows/tests.yml)
[![License](https://img.shields.io/github/license/jeffersongoncalves/laravel-rust-trustpilot?style=flat-square)](LICENSE.md)

Trustpilot REST API client for [Laravel for Rust](https://laravel.com/rust): business units, reviews (public and private), replies, invitations and tags. Built on the framework's HTTP client — `laravel::http::client::fake()` works in your tests.

Rust port of [jeffersongoncalves/laravel-trustpilot](https://github.com/jeffersongoncalves/laravel-trustpilot).

> Laravel for Rust is in beta (0.x). This crate follows it and may break with it until 1.0.

## Installation

```toml
[dependencies]
laravel-rust-trustpilot = { git = "https://github.com/jeffersongoncalves/laravel-rust-trustpilot" }
```

```rust
Application::configure()
    .with_providers(|providers| {
        providers.add(laravel_rust_trustpilot::TrustpilotServiceProvider);
    })
```

## Configuration

| Env | Default | Meaning |
|---|---|---|
| `TRUSTPILOT_API_KEY` | — | Authenticates the public endpoints (`apikey` header) |
| `TRUSTPILOT_API_SECRET` | — | With the key, mints the OAuth token for private endpoints |
| `TRUSTPILOT_BUSINESS_UNIT_ID` | — | Default business unit when a method gets `None` |
| `TRUSTPILOT_BASE_URL` | `https://api.trustpilot.com/v1` | |

The OAuth access token is cached in memory until 60 seconds before it expires.

## Usage

```rust
use laravel::container::Inject;
use laravel_rust_trustpilot::{Trustpilot, TrustpilotError, Auth};
use serde_json::json;

async fn example(tp: Inject<Trustpilot>) -> Result<(), TrustpilotError> {
    tp.business_units().search("example.com", 5).await?;
    tp.reviews().list(None, 20, "createdat.desc", Some(5), Some("en")).await?;
    tp.reviews().latest(10).await?;

    // Private endpoints (need the secret)
    tp.reviews().private(None, 20, None).await?;
    tp.reviews().reply("review-id", "Thanks for the feedback!").await?;
    tp.invitations().create("ada@example.com", "Ada", "order-1", "https://example.com", json!({}), None).await?;
    tp.tags().add("review-id", "source", "email").await?;

    // Anything else
    tp.get("/business-units/find", json!({ "name": "example.com" }), Auth::ApiKey).await?;
    Ok(())
}
```

Every call returns `serde_json::Value`. `TrustpilotError` is `Config`, `Api { status, message }` or `Http`.

## Testing

```bash
cargo test
```

## License

The MIT License (MIT). See [LICENSE](LICENSE.md).
