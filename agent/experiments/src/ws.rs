//! Experiments 3 and 4: the same stream as WebSocket messages, for tunnels that
//! carry only TCP (ARC-8). This measures the path; the payload is filler, so it
//! does not add the inner TLS layer the agent will use.

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;

use crate::measure::{self, is_probe, Token};

const MAX_MESSAGE: usize = 1024;

pub async fn listen(port: u16) -> anyhow::Result<()> {
    // Localhost only: the tunnel program runs on this PC.
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let token: Token = rand::random();
    println!("Token for the caller: {}", hex::encode(token));
    println!("Now start a tunnel to localhost port {port}. Press Ctrl+C to stop.");
    tokio::select! {
        result = serve(listener, token) => result,
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

async fn serve(listener: TcpListener, token: Token) -> anyhow::Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        let _ = stream.set_nodelay(true);
        tokio::spawn(async move {
            let config = WebSocketConfig::default()
                .max_message_size(Some(MAX_MESSAGE))
                .max_frame_size(Some(MAX_MESSAGE));
            let Ok(mut socket) =
                tokio_tungstenite::accept_async_with_config(stream, Some(config)).await
            else {
                return;
            };
            while let Some(Ok(message)) = socket.next().await {
                if let Message::Binary(data) = message {
                    if !is_probe(&data, &token) || socket.send(Message::Binary(data)).await.is_err()
                    {
                        break;
                    }
                }
            }
        });
    }
}

async fn measure_ws(url: &str, token: Token, seconds: u64) -> anyhow::Result<measure::Report> {
    let (socket, _) = tokio_tungstenite::connect_async_with_config(url, None, true).await?;
    let (mut sink, mut stream) = socket.split();
    let (tx, mut outgoing) = mpsc::channel::<Bytes>(64);
    let (incoming, rx) = mpsc::channel(64);
    let send_task = tokio::spawn(async move {
        while let Some(packet) = outgoing.recv().await {
            if sink.send(Message::Binary(packet)).await.is_err() {
                break;
            }
        }
    });
    let receive_task = tokio::spawn(async move {
        while let Some(Ok(message)) = stream.next().await {
            if let Message::Binary(data) = message {
                if incoming.send(data).await.is_err() {
                    break;
                }
            }
        }
    });
    let report = measure::run(token, tx, rx, seconds).await;
    send_task.abort();
    receive_task.abort();
    Ok(report)
}

pub async fn call(url: &str, token: &str, seconds: u64) -> anyhow::Result<()> {
    let report = measure_ws(url, measure::parse_token(token)?, seconds).await?;
    report.print("WebSocket");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn echoes_only_with_the_token() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(serve(listener, [5; 16]));
        let good = measure_ws(&url, [5; 16], 1).await.unwrap();
        assert_eq!(good.rtts.len(), 50);
        let bad = measure_ws(&url, [6; 16], 1).await.unwrap();
        assert!(bad.rtts.is_empty());
    }
}
