//! Test helpers: a scripted HTTP server on 127.0.0.1 (random port).

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: HeaderMap,
    pub body: String,
}

impl Recorded {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
    /// Binary body (images); wins over `body` when set.
    pub bytes: Option<Vec<u8>>,
    /// Answer only after this long (slow network).
    pub delay: Option<std::time::Duration>,
}

impl Reply {
    pub fn json(status: u16, body: &str) -> Reply {
        Reply {
            status,
            headers: vec![("content-type", "application/json".into())],
            body: body.to_string(),
            bytes: None,
            delay: None,
        }
    }
    pub fn empty(status: u16) -> Reply {
        Reply {
            status,
            headers: vec![],
            body: String::new(),
            bytes: None,
            delay: None,
        }
    }
    pub fn bytes(status: u16, content_type: &'static str, data: Vec<u8>) -> Reply {
        Reply {
            status,
            headers: vec![("content-type", content_type.into())],
            body: String::new(),
            bytes: Some(data),
            delay: None,
        }
    }
    pub fn delayed(mut self, d: std::time::Duration) -> Reply {
        self.delay = Some(d);
        self
    }
    pub fn header(mut self, k: &'static str, v: &str) -> Reply {
        self.headers.push((k, v.to_string()));
        self
    }
}

pub struct Mock {
    pub base: String,
    pub requests: Arc<Mutex<Vec<Recorded>>>,
}

impl Mock {
    pub fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
    pub fn log(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
    pub fn request(&self, i: usize) -> Recorded {
        self.requests.lock().unwrap()[i].clone()
    }
}

type Handler = dyn Fn(usize, &Recorded) -> Reply + Send + Sync;

struct S {
    log: Arc<Mutex<Vec<Recorded>>>,
    f: Box<Handler>,
}

async fn any(
    State(s): State<Arc<S>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let rec = Recorded {
        method: method.to_string(),
        path: uri.path().to_string(),
        query: uri.query().unwrap_or("").to_string(),
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    };
    let n = {
        let mut l = s.log.lock().unwrap();
        l.push(rec.clone());
        l.len() - 1
    };
    let r = (s.f)(n, &rec);
    if let Some(d) = r.delay {
        tokio::time::sleep(d).await;
    }
    let payload = r.bytes.unwrap_or_else(|| r.body.into_bytes());
    let mut resp = (StatusCode::from_u16(r.status).unwrap(), payload).into_response();
    for (k, v) in r.headers {
        resp.headers_mut().insert(k, v.parse().unwrap());
    }
    resp
}

/// Start a server; `f(n, request)` produces the reply to the n-th request (0-based).
pub async fn serve(f: impl Fn(usize, &Recorded) -> Reply + Send + Sync + 'static) -> Mock {
    let log = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::new(S {
        log: log.clone(),
        f: Box::new(f),
    });
    let app = Router::new().fallback(any).with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Mock {
        base: format!("http://{addr}"),
        requests: log,
    }
}
