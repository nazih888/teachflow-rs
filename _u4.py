import sys
sys.path.insert(0, '/tmp/tf')
from e import apply

apply('crates/teachflow-core/src/types.rs', [
    ('''    /// The picture as PNG.
    #[serde(skip)]
    pub png: Vec<u8>,
}''', '''    /// The picture as PNG, for the agent.
    #[serde(skip)]
    pub png: Vec<u8>,
    /// The same picture as JPEG, for the dashboard.
    #[serde(skip)]
    pub jpeg: Vec<u8>,
}'''),
])
apply('crates/teachflow-computer/src/screen.rs', [
    ('''            focused_window: focused,
            png,
        })''', '''            focused_window: focused,
            jpeg: std::fs::read(dir.join("screen.jpg")).unwrap_or_default(),
            png,
        })'''),
    ('''        let png = std::fs::read(&file).map_err(|e| format!("cannot read the picture: {e}"))?;''',
     '''        let png = std::fs::read(&file).map_err(|e| format!("cannot read the picture: {e}"))?;
        // The same picture once more, smaller, for the panel.
        let small = dir.join("screen.jpg");
        let _ = self
            .run_tool("scrot", &["--overwrite", "--silent", "--quality", "72", "--scale", "1040,812", &small.to_string_lossy()])
            .await;'''),
    ('''            focused_window: Some("Calculator".into()),
            png: vec![],
        };''', '''            focused_window: Some("Calculator".into()),
            png: vec![],
            jpeg: vec![],
        };'''),
    ('''cursor_y: 0.5, focused_window: None, png: vec![] };''', '''cursor_y: 0.5, focused_window: None, png: vec![], jpeg: vec![] };'''),
])
apply('crates/teachflow-computer/src/mock.rs', [
    ('''            ComputerAction::ObserveScreen
            | ComputerAction::ClickAt { .. }
            | ComputerAction::TypeOnScreen { .. }
            | ComputerAction::PressOnScreen { .. }
            | ComputerAction::LaunchApp { .. } => Err(ComputerError::Unsupported(format!(
                "this computer has no screen and no programs ({})",
                action.tool_name()
            ))),''', '''            ComputerAction::ObserveScreen
            | ComputerAction::ClickAt { .. }
            | ComputerAction::TypeOnScreen { .. }
            | ComputerAction::PressOnScreen { .. }
            | ComputerAction::LaunchApp { .. } => Err(ComputerError::Unsupported(format!(
                "this computer has no screen and no programs ({})",
                action.tool_name()
            ))),
            ComputerAction::SignIn { tab_id, .. } | ComputerAction::SignUp { tab_id } => {
                let mut result = self.mutate(tab_id, action, "Signed in to the page".to_string());
                result.data = json!({ "signed_in": true, "site": "https://mock.local", "account": "demo", "saved_for_next_time": true });
                Ok(result)
            }'''),
    ('''            ComputerAction::SignIn { .. } | ComputerAction::SignUp { .. } => Err(ComputerError::Unsupported(
                "signing in is done by Teachflow itself".into(),
            )),
''', ''),
])
apply('crates/teachflow-app/src/desk.rs', [
    ('''        let jpeg = png_to_jpeg(&picture.png)?;
        let digest = teachflow_computer::files::sha256_hex(&jpeg);
        Ok(Some((digest, jpeg)))''', '''        if picture.jpeg.is_empty() {
            return Ok(None);
        }
        let digest = teachflow_computer::files::sha256_hex(&picture.jpeg);
        Ok(Some((digest, picture.jpeg)))'''),
    ('''/// The picture of the screen as JPEG: what the panel shows of pages too.
fn png_to_jpeg(png: &[u8]) -> Result<Vec<u8>, String> {
    // `scrot` can write JPEG itself; the caller asks for PNG only for the agent.
    let _ = png;
    Err("the screen picture is not available as JPEG".into())
}

''', ''),
])
apply('crates/teachflow-app/src/server.rs', [
    ('''    let after = query.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
    let wait = query.get("fresh").is_none();
    let started = std::time::Instant::now();
    let mut last: Option<(u64, Vec<u8>)> = None;
    let mut number = after;
    loop {
        let Some((digest, jpeg)) = state.desk.screen_picture().await.map_err(page_problem)? else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        if number != after && last.as_ref().is_none_or(|(_, old)| *old != jpeg) {
            last = Some((number, jpeg));
            break;
        }
        number += 1;
        if last.is_none() && number == after + 1 && !wait {
            last = Some((number, jpeg));
            break;
        }
        last = Some((number, jpeg));
        if !wait || started.elapsed() > Duration::from_secs(8) {
            if wait {
                return Ok(StatusCode::NO_CONTENT.into_response());
            }
            break;
        }
        let _ = digest;
        tokio::time::sleep(Duration::from_millis(450)).await;
    }
    let Some((number, jpeg)) = last else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };''', '''    // The first request asks for a picture; later ones wait for a new one.
    let after: Option<u64> = query.get("after").and_then(|v| v.parse().ok());
    let started = std::time::Instant::now();
    let number = loop {
        match state.desk.screen_picture().await {
            Ok(Some((digest, jpeg))) => {
                let number = u64::from_str_radix(digest.get(..12).unwrap_or("0"), 16).unwrap_or(0);
                if after != Some(number) {
                    return Ok((
                        [
                            (header::CONTENT_TYPE.as_str(), "image/jpeg".to_string()),
                            (header::CACHE_CONTROL.as_str(), "no-store".to_string()),
                            ("x-picture", number.to_string()),
                        ],
                        jpeg,
                    )
                        .into_response());
                }
            }
            Ok(None) => {
                if after.is_none() {
                    return Err(page_problem("the screen has nothing to show yet".into()));
                }
            }
            Err(e) => return Err(page_problem(e)),
        }
        if started.elapsed() > Duration::from_secs(8) {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };'''),
])
s=open('crates/teachflow-app/src/server.rs').read()
i=s.index('    let number = loop {', s.index('async fn api_screen_picture'))
j=s.index('    Ok((\n        [\n            (header::CONTENT_TYPE.as_str(), "image/jpeg"', i)
j2=s.index('        jpeg,\n    )\n        .into_response())', j)
print(s[j:j2+200])
