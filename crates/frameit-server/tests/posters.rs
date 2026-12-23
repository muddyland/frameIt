//! `/api/posters` and the files behind it.
//!
//! Ported: test_posters.py, test_security.py::TestUploadValidation and the
//! poster cases of test_stability.py::TestInputCoercion. Changed on purpose:
//! `POST /posters` instead of `/posters/upload`; GIF is accepted; the stored
//! name no longer contains the client's; `""` in a PATCH stays `""` (blank)
//! instead of becoming null; reorder takes `{ids: [...]}`.

mod common;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use common::{Client, Resp, TestServer};
use frameit_server::media::is_poster_name;
use serde_json::{Value, json};

const JPEG: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF fake jpeg";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n fake png";
const WEBP: &[u8] = b"RIFF\x00\x00\x00\x00WEBPVP8 fake";
const GIF: &[u8] = b"GIF89a fake gif image";

/// A multipart body; a part with a file name is a file.
fn multipart(parts: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
    let mut b = Vec::new();
    for (name, filename, data) in parts {
        b.extend_from_slice(b"--XX\r\nContent-Disposition: form-data; name=\"");
        b.extend_from_slice(name.as_bytes());
        b.push(b'"');
        if let Some(f) = filename {
            b.extend_from_slice(format!("; filename=\"{f}\"").as_bytes());
        }
        b.extend_from_slice(b"\r\n\r\n");
        b.extend_from_slice(data);
        b.extend_from_slice(b"\r\n");
    }
    b.extend_from_slice(b"--XX--\r\n");
    b
}

async fn post_body(admin: &Client<'_>, body: Vec<u8>) -> Resp {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/posters")
        .header(header::COOKIE, admin.cookie.as_ref().unwrap())
        .header("x-csrf-token", admin.csrf.as_ref().unwrap())
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=XX")
        .body(Body::from(body))
        .unwrap();
    admin.server.send(req).await
}

async fn upload(admin: &Client<'_>, data: &[u8]) -> Resp {
    let parts: [(&str, Option<&str>, &[u8]); 3] = [
        ("file", Some("movie.jpg"), data),
        ("title_above", None, b"Now Playing"),
        ("title_below", None, b"In Theaters"),
    ];
    post_body(admin, multipart(&parts)).await
}

/// Everything in the images directory, temporary files included.
fn stored(s: &TestServer) -> Vec<String> {
    std::fs::read_dir(s.dir.path().join("images"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[tokio::test]
async fn upload_list_and_serve() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    assert_eq!(admin.get("/api/posters").await.json(), json!([]));

    for (data, ext, mime) in [
        (JPEG, "jpg", "image/jpeg"),
        (PNG, "png", "image/png"),
        (WEBP, "webp", "image/webp"),
        (GIF, "gif", "image/gif"),
    ] {
        // Always "movie.jpg": the content decides, not the name.
        let r = upload(&admin, data).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let p = r.json();
        assert_eq!(p["title_above"], "Now Playing");
        assert_eq!(p["title_below"], "In Theaters");
        assert_eq!(p["active"], true);
        let name = p["filename"].as_str().unwrap();
        assert!(is_poster_name(name) && name.ends_with(ext), "{name}");
        assert!(!name.contains("movie"), "{name}");
        assert_eq!(p["url"], format!("/images/{name}"));
        assert_eq!(
            std::fs::read(s.dir.path().join("images").join(name)).unwrap(),
            data
        );
        // Public: a kiosk has no admin session.
        let img = s.get(p["url"].as_str().unwrap()).await;
        assert_eq!(img.status, StatusCode::OK);
        assert_eq!(img.headers[header::CONTENT_TYPE], mime);
    }
    let list = admin.get("/api/posters").await.json();
    let order: Vec<&Value> = list.as_array().unwrap().iter().map(|p| &p["id"]).collect();
    assert_eq!(order, [1, 2, 3, 4], "new posters go last");
    assert_eq!(stored(&s).len(), 4, "no temporary files");
}

#[tokio::test]
async fn optional_fields_default() {
    let s = TestServer::new().await;
    let admin = s.admin().await;
    let r = post_body(&admin, multipart(&[("file", Some("a.jpg"), JPEG)])).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let p = r.json();
    assert_eq!(
        (&p["title_above"], &p["title_below"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(p["active"], true);
    // An empty form field is "not filled in".
    let parts: [(&str, Option<&str>, &[u8]); 3] = [
        ("title_above", None, b"  "),
        ("active", None, b"false"),
        ("file", Some("a.jpg"), JPEG),
    ];
    let p = post_body(&admin, multipart(&parts)).await.json();
    assert_eq!(p["title_above"], Value::Null);
    assert_eq!(p["active"], false);
}

#[tokio::test]
async fn a_refused_upload_leaves_nothing_behind() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let long = "x".repeat(256);
    let mut cut_off = multipart(&[("file", Some("a.jpg"), JPEG)]);
    cut_off.truncate(cut_off.len() - 12);
    for (what, body, detail) in [
        (
            "a page named .jpg",
            multipart(&[("file", Some("evil.jpg"), b"<script>alert(1)</script>")]),
            "not a valid",
        ),
        (
            "SVG",
            multipart(&[(
                "file",
                Some("a.svg"),
                b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
            )]),
            "not a valid",
        ),
        (
            "too short to tell",
            multipart(&[("file", Some("a.jpg"), b"\xff\xd8\xff")]),
            "not a valid",
        ),
        (
            "empty",
            multipart(&[("file", Some("a.jpg"), b"")]),
            "not a valid",
        ),
        (
            "no file",
            multipart(&[("title_above", None, b"t")]),
            "no 'file'",
        ),
        (
            "two files",
            multipart(&[("file", Some("a.jpg"), JPEG), ("file", Some("b.jpg"), JPEG)]),
            "one 'file'",
        ),
        (
            "a title too long, after the file",
            multipart(&[
                ("file", Some("a.jpg"), JPEG),
                ("title_below", None, long.as_bytes()),
            ]),
            "at most 255",
        ),
        ("a connection cut off", cut_off, ""),
    ] {
        let r = post_body(&admin, body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{what}: {}", r.body);
        assert!(r.detail().contains(detail), "{what}: {}", r.body);
        assert_eq!(stored(&s), [""; 0], "{what}");
    }
    let r = admin.post_json("/api/posters", &json!({})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "not multipart");
    assert!(!r.detail().is_empty());
    assert_eq!(admin.get("/api/posters").await.json(), json!([]));
}

/// The upload route takes `MAX_UPLOAD_MB`, the rest of the API stays at 1 MiB.
#[tokio::test]
async fn the_size_limit_is_max_upload_mb_and_only_for_uploads() {
    let s = TestServer::with_env(&[("MAX_UPLOAD_MB", "3")]).await;
    let mut admin = s.admin().await;
    let image = |size: usize| {
        let mut v = JPEG.to_vec();
        v.resize(size, 0);
        v
    };
    let r = upload(&admin, &image(2 * 1024 * 1024)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let r = upload(&admin, &image(3 * 1024 * 1024)).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert!(!r.detail().is_empty());
    assert_eq!(stored(&s).len(), 1, "the refused one is gone");

    let big = json!({ "title_above": "x".repeat(2 * 1024 * 1024) });
    let r = admin.patch_json("/api/posters/1", &big).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
}

/// `null` is the default banner rotation, `""` is deliberately blank.
#[tokio::test]
async fn patch_tells_null_from_blank() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    upload(&admin, JPEG).await;
    let url = "/api/posters/1";
    for (sent, above, below) in [
        (
            json!({ "title_above": "" }),
            json!(""),
            json!("In Theaters"),
        ),
        (
            json!({ "title_above": null }),
            Value::Null,
            json!("In Theaters"),
        ),
        (
            json!({ "title_below": " New Sub " }),
            Value::Null,
            json!("New Sub"),
        ),
        (json!({}), Value::Null, json!("New Sub")),
        (
            json!({ "title_above": "Updated", "title_below": "" }),
            json!("Updated"),
            json!(""),
        ),
    ] {
        let r = admin.patch_json(url, &sent).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let p = r.json();
        assert_eq!(
            (&p["title_above"], &p["title_below"]),
            (&above, &below),
            "{sent}"
        );
        assert_eq!(admin.get("/api/posters").await.json()[0], p);
    }
    let p = admin
        .patch_json(url, &json!({ "active": false }))
        .await
        .json();
    assert_eq!(
        (&p["active"], &p["title_above"]),
        (&json!(false), &json!("Updated"))
    );
    let p = admin
        .patch_json(url, &json!({ "sort_order": 5 }))
        .await
        .json();
    assert_eq!((&p["sort_order"], &p["active"]), (&json!(5), &json!(false)));
}

#[tokio::test]
async fn a_bad_patch_changes_nothing() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    upload(&admin, JPEG).await;
    let before = admin.get("/api/posters").await.json();
    for bad in [
        json!({ "title_above": ["a"] }),
        json!({ "title_above": "fine", "title_below": 42 }),
        json!({ "title_above": "x".repeat(256) }),
        json!({ "title_above": "fine", "active": null }),
        json!({ "sort_order": "x" }),
        json!({ "sort_order": 100_001 }),
        json!([1]),
    ] {
        let r = admin.patch_json("/api/posters/1", &bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
        assert_eq!(admin.get("/api/posters").await.json(), before, "{bad}");
    }
    let r = admin
        .patch_json("/api/posters/9999", &json!({ "title_above": "x" }))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.detail(), "poster not found");
}

#[tokio::test]
async fn reorder() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    for _ in 0..4 {
        upload(&admin, JPEG).await;
    }
    for (ids, order) in [
        (json!([3, 1, 2, 4]), [3, 1, 2, 4]),
        // Unnamed ones keep their order, after the named ones; gone ids are skipped.
        (json!([4, 999]), [4, 3, 1, 2]),
        (json!([]), [4, 3, 1, 2]),
    ] {
        let r = admin
            .post_json("/api/posters/reorder", &json!({ "ids": ids }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let list = admin.get("/api/posters").await.json();
        let got: Vec<i64> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_i64().unwrap())
            .collect();
        assert_eq!(got, order, "{ids}");
    }
    for bad in [
        json!({ "nope": 1 }),
        json!({ "ids": 3 }),
        json!({ "ids": [1, "x"] }),
        json!({ "ids": [1, 1] }),
        json!([{ "id": 1, "sort_order": 3 }]),
    ] {
        let r = admin.post_json("/api/posters/reorder", &bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn delete_removes_the_row_and_the_file() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let url = upload(&admin, JPEG).await.json()["url"].clone();
    assert_eq!(stored(&s).len(), 1);
    let r = admin.delete("/api/posters/1").await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
    assert_eq!(stored(&s), [""; 0]);
    assert_eq!(admin.get("/api/posters").await.json(), json!([]));
    assert_eq!(
        s.get(url.as_str().unwrap()).await.status,
        StatusCode::NOT_FOUND
    );
    let r = admin.delete("/api/posters/1").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

/// A file name from an imported database is not a path to delete.
#[tokio::test]
async fn delete_never_leaves_the_images_directory() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let key = s.dir.path().join("config/secret.key");
    assert!(key.exists());
    sqlx::query("INSERT INTO poster (filename) VALUES ('../config/secret.key')")
        .execute(&s.state.db.write)
        .await
        .unwrap();
    let r = admin.delete("/api/posters/1").await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(key.exists());
}
