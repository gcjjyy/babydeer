//! Answers the web view when it asks for a picture, a sound or a film in an archive. The
//! address names an open archive and an entry of it, never a path.

use tauri::{
    UriSchemeContext, UriSchemeResponder,
    http::{Request, Response, StatusCode, header},
};

use crate::windows;

pub const SCHEME: &str = "babydeer";

pub fn answer(
    context: UriSchemeContext<'_, tauri::Wry>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let app = context.app_handle().clone();
    let label = context.webview_label().to_owned();
    // Unpacking takes a while.
    tauri::async_runtime::spawn_blocking(move || {
        let range = request.headers().get(header::RANGE);
        let range = range.and_then(|range| range.to_str().ok());
        let path = request.uri().path();
        let answer = windows::all(&app)
            .get(&label)
            .map(|window| window.desktop.serve(path, range));
        let Some(answer) = answer else {
            return responder.respond(empty(StatusCode::NOT_FOUND));
        };
        let mut response = Response::builder()
            .status(answer.status)
            // To the web view, this is another server than the one of the page.
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
        for (name, value) in answer.headers {
            response = response.header(name, value);
        }
        let response = response.body(answer.body);
        responder.respond(response.unwrap_or_else(|_| empty(StatusCode::INTERNAL_SERVER_ERROR)));
    });
}

fn empty(status: StatusCode) -> Response<Vec<u8>> {
    let mut response = Response::new(Vec::new());
    *response.status_mut() = status;
    response
}
