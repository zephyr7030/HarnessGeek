use std::io::{Read, Write};

fn serve_once(content_type: &'static str, body: &'static str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/page", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0_u8; 4096];
        let _ = stream.read(&mut buffer).unwrap();
        write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    url
}

#[tokio::test]
async fn html_pages_come_back_as_markdown() {
    let client = daemon::agent::provider::http_client().unwrap();
    let url = serve_once(
        "text/html; charset=utf-8",
        "<html><body><h1>Title</h1><p>Some <b>bold</b> text.</p></body></html>",
    );
    let text = daemon::agent::tools::fetch(&client, &url).await.unwrap();
    assert!(text.contains("# Title"), "{text}");
    assert!(text.contains("**bold**"), "{text}");
    let url = serve_once("image/png", "x");
    assert!(
        daemon::agent::tools::fetch(&client, &url)
            .await
            .unwrap_err()
            .contains("not text")
    );
    assert!(daemon::agent::tools::fetch(&client, "ftp://x").await.is_err());
}
