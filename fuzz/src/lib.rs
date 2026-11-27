#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::sync::OnceLock;

use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, Request};
use fastwa_server::json::ApiJson;
use fastwa_server::multipart::Parts;
use futures_util::stream;
use serde::de::DeserializeOwned;
use tokio::runtime::{Builder, Runtime};

fn run<F: Future>(future: F) -> F::Output {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap_or_else(|error| panic!("runtime: {error}"))
        })
        .block_on(future)
}

pub fn decode_json<T: DeserializeOwned>(data: &[u8]) {
    let request = Request::new(Body::from(data.to_vec()));
    let _ = run(ApiJson::<T>::from_request(request, &()));
}

pub fn read_multipart(data: &[u8]) {
    let Some((&frame_size, body)) = data.split_first() else {
        return;
    };
    let frames: Vec<Result<Bytes, Infallible>> = body
        .chunks(usize::from(frame_size) % 64 + 1)
        .map(|frame| Ok(Bytes::copy_from_slice(frame)))
        .collect();
    let mut parts = Parts::new(Body::from_stream(stream::iter(frames)), "fuzzboundary");
    let delivered = run(async {
        let mut delivered = 0;
        while let Ok(Some(_)) = parts.next_part().await {
            while let Ok(Some(chunk)) = parts.next_chunk().await {
                delivered += chunk.len();
            }
        }
        delivered
    });
    assert!(delivered <= body.len());
}
