use axum::{http::header, response::IntoResponse, routing::get, Router};

const PLAINTEXT: &str = "Hello, World!";
const JSON_BODY: &str = r#"{"message":"Hello, World!"}"#;

async fn plaintext() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/plain")],
        PLAINTEXT,
    )
}

async fn json() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        JSON_BODY,
    )
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);
    let app = Router::new()
        .route("/plaintext", get(plaintext))
        .route("/json", get(json));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .expect("bind");
    axum::serve(listener, app).await.expect("serve");
}
