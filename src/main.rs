use axum::{
    body::Body,
    extract::Request,
    http::{header, HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, put},
    Router,
};
use tower_http::cors::CorsLayer;
use tokio::net::TcpListener;
use std::time::Duration;

async fn health_check() -> impl IntoResponse {
    println!("Health check called");
    (StatusCode::OK, "Server is running")
}

pub async fn download_file(
    uri: Uri,
    request: Request<Body>,
) ->  Result<Response, StatusCode> {
    let path = uri.path();
    let key = path.strip_prefix("/download").unwrap_or(path);
    let full_path = if let Some(query) = uri.query() {
        format!("{}?{}", key, query)
    } else {
        key.to_string()
    };

    let url = format!("http://127.0.0.1:9000{}", full_path);

    let request_headers = request.headers();
    let method = request.method().clone();
    
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    
    let mut request_builder = match method {
        Method::GET => client.get(url),
        Method::HEAD => client.head(url),
        _ => return Err(StatusCode::METHOD_NOT_ALLOWED),
    };
    
    let headers_to_forward = [
        "range",
        "if-range", 
        "if-match",
        "if-none-match",
        "if-modified-since",
        "if-unmodified-since",
        "cache-control",
        "user-agent",
    ];
    
    for header_name in headers_to_forward {
        if let Some(header_value) = request_headers.get(header_name) {
            request_builder = request_builder.header(header_name, header_value);
            println!("Forwarding {}: {:?}", header_name, header_value);
        }
    }
    
    let response = request_builder
        .send()
        .await
        .map_err(|e| {
            eprintln!("Failed to fetch from storage: {}", e);
            StatusCode::BAD_GATEWAY
        })?;

    let status = response.status();
    println!("Storage response status: {}", status);
    
    let response_status = match status.as_u16() {
        200 => StatusCode::OK,
        206 => StatusCode::PARTIAL_CONTENT,
        304 => StatusCode::NOT_MODIFIED,
        404 => StatusCode::NOT_FOUND,
        403 => StatusCode::FORBIDDEN,
        416 => StatusCode::RANGE_NOT_SATISFIABLE,
        _ => {
            eprintln!("Unexpected storage response status: {}", status);
            StatusCode::BAD_GATEWAY
        }
    };

    let mut response_headers = HeaderMap::new();
    
    for (key, value) in response.headers() {
        match key.as_str() {
            "connection" | "upgrade" | "proxy-authenticate" | "proxy-authorization" 
            | "te" | "trailers" | "transfer-encoding" => {
            }
            _ => {
                response_headers.insert(key.clone(), value.clone());
            }
        }
    }
    
    response_headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*".parse().unwrap());
    response_headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        "Range, If-Range, Content-Range, Content-Length, Content-Type".parse().unwrap(),
    );
    response_headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        "Content-Range, Content-Length, Accept-Ranges, Content-Type, ETag, Last-Modified".parse().unwrap(),
    );

    if method == Method::HEAD {
        return Ok((response_status, response_headers).into_response());
    }

    let stream = response.bytes_stream();
    let body = Body::from_stream(stream);

    Ok((response_status, response_headers, body).into_response())
}

pub async fn upload(
    uri: Uri,
    body: Body,
) -> Response {
    let path = uri.path();
    let key = path.strip_prefix("/upload").unwrap_or(path);
    let full_path = if let Some(query) = uri.query() {
        format!("{}?{}", key, query)
    } else {
        key.to_string()
    };

    let bytes = match axum::body::to_bytes(body, 1024 * 1024 * 50).await {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Failed to read request body: {}", e);
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Body::from("Failed to read request body"))
                .unwrap();
        }
    };

    let url = format!("http://127.0.0.1:9000{}", full_path);
    let client = reqwest::Client::new();

    match client.put(&url).body(bytes).send().await {
        Ok(resp) => {
            let mut builder = Response::builder().status(resp.status());
            for (name, value) in resp.headers() {
                builder = builder.header(name, value);
            }

            let body_bytes = resp.bytes().await.unwrap_or_default();
            builder.body(Body::from(body_bytes)).unwrap()
        }
        Err(e) => {
            eprintln!("Error uploading to MinIO: {}", e);
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .body(Body::from("Upload failed"))
                .unwrap()
        }
    }
}

#[tokio::main]
async fn main() {
    println!("Setting up routes...");
    let app = Router::new()
        .route("/", get(health_check))
        .route("/download/*key", get(download_file))
        .route("/upload/*key", put(upload))
        .fallback(|| async { 
            println!("Fallback route hit - no matching route found");
            (StatusCode::NOT_FOUND, "No matching route") 
        })
        .layer(CorsLayer::permissive());

    let listener = TcpListener::bind("127.0.0.1:4000").await.unwrap();
    println!("Listening on 127.0.0.1:4000");
    axum::serve(listener, app).await.unwrap();
}
