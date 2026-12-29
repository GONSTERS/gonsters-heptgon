//! What the fake daemons of the tests share.

use axum::Router;
use axum::extract::RawQuery;
use axum::routing::get;
use heptgon_config::api_proof;

/// `router`, which also shows that it holds `token`, as `heptgond` does.
pub(crate) fn proving(token: &'static str, router: Router) -> Router {
    let proof = get(move |RawQuery(query): RawQuery| async move {
        let nonce = query.unwrap_or_default().replace("nonce=", "");
        let proof = api_proof::proof(token, &nonce).unwrap_or_default();
        format!("{{\"proof\":\"{proof}\"}}")
    });
    router.route("/v1/proof", proof)
}
