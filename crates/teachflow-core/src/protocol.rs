//! Brain protocol — tolerant parsing and validation of the JSON decisions
//! produced by language models.
//!
//! Models are unreliable JSON generators. This module:
//!  - extracts a JSON object from prose / fenced code blocks,
//!  - normalizes camelCase keys and common field aliases,
//!  - fills missing ids and defaults in intent analysis,
//!  - accepts several common action tool names,
//!  - validates the decision into the typed [`BrainDecision`] model,
//!  - synthesizes a default expected outcome for mutations so verification is
//!    never skipped.

use crate::types::*;
use chrono::Utc;
use serde_json::{json, Map, Value};

// ---------------------------------------------------------------------------
// JSON extraction
// ---------------------------------------------------------------------------

fn strip_trailing_commas(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escape = false;
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if in_string {
            out.push(ch);
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                i += 1;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn find_balanced_object(input: &str) -> Option<&str> {
    let start = input.find('{')?;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    for (offset, ch) in input[start..].char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&input[start..start + offset + ch.len_utf8()]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Extract the first JSON object from a model response.
pub fn extract_json_object(text: &str) -> Result<Value, String> {
    let mut candidate = text.trim();
    if let Some(stripped) = candidate.strip_prefix("```") {
        let after_lang = stripped.find('\n').map(|i| &stripped[i + 1..]).unwrap_or(stripped);
        candidate = after_lang.trim();
        if let Some(end) = candidate.rfind("```") {
            candidate = candidate[..end].trim();
        }
    }
    if let Ok(value) = serde_json::from_str::<Value>(candidate) {
        if value.is_object() {
            return Ok(value);
        }
    }
    let Some(slice) = find_balanced_object(candidate) else {
        return Err(format!(
            "no JSON object found in the model response (starts with: {})",
            candidate.chars().take(160).collect::<String>()
        ));
    };
    let cleaned = strip_trailing_commas(slice);
    serde_json::from_str::<Value>(&cleaned).map_err(|err| {
        format!(
            "invalid JSON object: {err} (starts with: {})",
            slice.chars().take(200).collect::<String>()
        )
    })
}

// ---------------------------------------------------------------------------
// Key normalization
// ---------------------------------------------------------------------------

fn camel_to_snake(key: &str) -> String {
    if !key.chars().any(|c| c.is_ascii_uppercase()) {
        return key.to_string();
    }
    let mut out = String::with_capacity(key.len() + 4);
    for (index, ch) in key.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if index > 0 && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn normalize_keys(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let original = std::mem::take(map);
            for (key, mut child) in original {
                normalize_keys(&mut child);
                map.insert(camel_to_snake(&key), child);
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_keys(item);
            }
        }
        _ => {}
    }
}

fn string_array(value: &mut Value) {
    match value {
        Value::String(text) => {
            let items: Vec<Value> = text
                .split('\n')
                .map(|s| s.trim().trim_start_matches("- ").trim().to_string())
                .filter(|s| !s.is_empty())
                .map(Value::String)
                .collect();
            *value = Value::Array(items);
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                if !item.is_string() {
                    *item = Value::String(item.to_string());
                }
            }
        }
        _ => {}
    }
}

fn ensure_string(map: &mut Map<String, Value>, key: &str, fallback: &str) {
    let needs = map
        .get(key)
        .map(|v| v.is_null() || v.as_str().map(|s| s.trim().is_empty()).unwrap_or(true))
        .unwrap_or(true);
    if needs {
        map.insert(key.to_string(), Value::String(fallback.to_string()));
    }
}

fn ensure_id(map: &mut Map<String, Value>, prefix: &str) {
    let needs = map
        .get("id")
        .map(|v| v.as_str().map(|s| s.trim().is_empty()).unwrap_or(true))
        .unwrap_or(true);
    if needs {
        map.insert(
            "id".to_string(),
            Value::String(format!("{prefix}-{}", short_id())),
        );
    }
}

fn object_or_string_array(
    value: &mut Value,
    prefix: &str,
    string_key: &str,
    extra: impl Fn(&mut Map<String, Value>),
) {
    if value.is_null() {
        *value = Value::Array(vec![]);
        return;
    }
    if let Some(text) = value.as_str().map(str::to_string) {
        *value = Value::Array(vec![Value::String(text)]);
    }
    let Some(items) = value.as_array_mut() else {
        return;
    };
    for item in items.iter_mut() {
        if let Some(text) = item.as_str().map(str::to_string) {
            let mut map = Map::new();
            map.insert(string_key.to_string(), Value::String(text));
            *item = Value::Object(map);
        }
        if let Some(map) = item.as_object_mut() {
            ensure_id(map, prefix);
            extra(map);
        }
    }
}

fn normalize_fact_status(value: &mut Value) {
    let Some(text) = value.as_str().map(|s| s.to_lowercase()) else {
        return;
    };
    let mapped = match text.as_str() {
        "confirmed" | "verified" | "fact" | "certain" => "confirmed",
        "inferred" | "assumed" | "assumption" | "likely" => "inferred",
        "unknown" | "uncertain" => "unknown",
        "conflicting" | "contradiction" | "conflict" => "conflicting",
        "outdated" | "stale" | "old" => "outdated",
        _ => "inferred",
    };
    *value = Value::String(mapped.to_string());
}

fn normalize_fact_items(value: &mut Value) {
    if let Some(text) = value.as_str().map(str::to_string) {
        *value = Value::Array(vec![json!({ "statement": text })]);
    }
    let Some(items) = value.as_array_mut() else {
        return;
    };
    for item in items.iter_mut() {
        if let Some(text) = item.as_str().map(str::to_string) {
            *item = json!({ "statement": text });
        }
        if let Some(map) = item.as_object_mut() {
            if !map.contains_key("statement") {
                if let Some(text) = map
                    .remove("fact")
                    .or_else(|| map.remove("text"))
                    .or_else(|| map.remove("claim"))
                {
                    map.insert("statement".to_string(), text);
                }
            }
            ensure_string(map, "statement", "");
            if let Some(status) = map.get_mut("status") {
                normalize_fact_status(status);
            }
            if let Some(source) = map.get_mut("source") {
                if !source.is_string() {
                    *source = Value::String(source.to_string());
                }
            }
            if let Some(evidence) = map.get_mut("evidence") {
                if !evidence.is_string() {
                    *evidence = Value::String(evidence.to_string());
                }
            }
        }
    }
}

fn normalize_task_spec(spec: &mut Map<String, Value>) {
    if !spec.contains_key("objective") {
        spec.insert("objective".to_string(), Value::String(String::new()));
    }
    if let Some(value) = spec.remove("requirements") {
        spec.entry("explicit_requirements".to_string()).or_insert(value);
    }
    for (key, prefix, string_key) in [
        ("explicit_requirements", "r", "description"),
        ("implicit_requirements", "r", "description"),
    ] {
        if let Some(value) = spec.get_mut(key) {
            let explicit = key == "explicit_requirements";
            object_or_string_array(value, prefix, string_key, |map| {
                ensure_string(map, "description", "");
                map.insert("explicit".to_string(), Value::Bool(explicit));
            });
        }
    }
    if let Some(value) = spec.get_mut("constraints") {
        object_or_string_array(value, "c", "description", |map| {
            ensure_string(map, "description", "");
            map.entry("hard".to_string()).or_insert(Value::Bool(true));
        });
    }
    if let Some(value) = spec.get_mut("deliverables") {
        object_or_string_array(value, "d", "description", |map| {
            ensure_string(map, "description", "");
            ensure_string(map, "kind", "");
        });
    }
    if let Some(value) = spec.get_mut("unknowns") {
        object_or_string_array(value, "u", "question", |map| {
            ensure_string(map, "question", "");
            map.entry("material".to_string()).or_insert(Value::Bool(true));
            map.entry("can_discover_safely".to_string())
                .or_insert(Value::Bool(false));
        });
    }
    if let Some(value) = spec.get_mut("assumptions") {
        object_or_string_array(value, "as", "statement", |map| {
            ensure_string(map, "statement", "");
            map.entry("reversible".to_string()).or_insert(Value::Bool(true));
            map.entry("created_at".to_string())
                .or_insert(Value::String(Utc::now().to_rfc3339()));
        });
    }
    if let Some(value) = spec.get_mut("completion_criteria") {
        object_or_string_array(value, "cc", "description", |map| {
            ensure_string(map, "description", "");
        });
    }
    if let Some(value) = spec.get_mut("preferences") {
        string_array(value);
    }
    if let Some(value) = spec.get_mut("prohibited_actions") {
        string_array(value);
    }
}

fn normalize_plan_drafts(value: &mut Value) {
    if let Some(text) = value.as_str().map(str::to_string) {
        *value = Value::Array(vec![json!({ "title": text })]);
    }
    let Some(items) = value.as_array_mut() else {
        return;
    };
    for item in items.iter_mut() {
        if let Some(text) = item.as_str().map(str::to_string) {
            *item = json!({ "title": text });
        }
        if let Some(map) = item.as_object_mut() {
            if !map.contains_key("title") {
                if let Some(text) = map
                    .remove("step")
                    .or_else(|| map.remove("name"))
                    .or_else(|| map.remove("description"))
                {
                    map.insert("title".to_string(), text);
                }
            }
            ensure_string(map, "title", "Next step");
            if let Some(deps) = map.get_mut("depends_on") {
                string_array(deps);
            }
            if let Some(refs) = map.get_mut("goal_refs") {
                string_array(refs);
            }
        }
    }
}

/// Normalize the intent analysis JSON into a shape `GoalAnalysis` can parse.
pub fn normalize_goal_analysis(mut value: Value) -> Value {
    normalize_keys(&mut value);
    if !value.is_object() {
        return value;
    }
    let obj = value.as_object_mut().unwrap();

    let plan = obj
        .remove("initial_plan")
        .or_else(|| obj.remove("plan"))
        .or_else(|| obj.remove("steps"));
    let top_level_keys = [
        "objective",
        "intent_summary",
        "explicit_requirements",
        "requirements",
        "implicit_requirements",
        "preferences",
        "constraints",
        "deliverables",
        "prohibited_actions",
        "unknowns",
        "assumptions",
        "completion_criteria",
    ];
    if !obj.get("task_spec").map(|v| v.is_object()).unwrap_or(false) {
        let mut spec = Map::new();
        for key in top_level_keys {
            if let Some(v) = obj.remove(key) {
                spec.insert(key.to_string(), v);
            }
        }
        if !spec.is_empty() {
            obj.insert("task_spec".to_string(), Value::Object(spec));
        }
    }
    if let Some(plan) = plan {
        obj.insert("initial_plan".to_string(), plan);
    }
    if let Some(spec) = obj.get_mut("task_spec").and_then(|v| v.as_object_mut()) {
        normalize_task_spec(spec);
    }
    if let Some(plan) = obj.get_mut("initial_plan") {
        normalize_plan_drafts(plan);
    }
    if let Some(questions) = obj.get_mut("clarification_questions") {
        string_array(questions);
    }
    if obj.get("reply").map(|v| !v.is_string()).unwrap_or(false) {
        obj.remove("reply");
    }
    if !obj.contains_key("needs_clarification") {
        let has_questions = obj
            .get("clarification_questions")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        obj.insert("needs_clarification".to_string(), Value::Bool(has_questions));
    }
    value
}

// ---------------------------------------------------------------------------
// Decision normalization
// ---------------------------------------------------------------------------

fn canonical_tool(tool: &str) -> String {
    let normalized = tool
        .trim()
        .to_lowercase()
        .replace([' ', '-'], "_");
    match normalized.as_str() {
        "goto" | "go_to" | "navigate_to" | "open_url" | "visit" => "navigate",
        "new_tab" | "create_tab" => "open_tab",
        "close" | "close_current_tab" => "close_tab",
        "tabs" | "get_tabs" => "list_tabs",
        "type" | "input" | "fill" | "set_text" | "type_into" => "type_text",
        "press_key" | "keypress" | "hotkey" | "key" => "press",
        "scroll_page" | "scroll_by" => "scroll",
        "select" | "choose" | "choose_option" => "select_option",
        "upload" | "attach_file" | "choose_file" => "upload_file",
        "download_file" | "save_file" => "download",
        "extract" | "get_text" | "read_text" | "extract_text_from" => "extract_text",
        "screenshot" | "capture_screenshot" | "capture" => "screenshot",
        "sleep" | "pause" | "delay" => "wait",
        "read" | "read_text_file" | "open_file" => "read_file",
        "write" | "write_text_file" | "save_file_content" => "write_file",
        "edit" | "replace" | "str_replace" | "replace_in_file" | "modify_file" => "edit_file",
        "ls" | "list_directory" | "dir" | "list_folder" => "list_dir",
        "cp" | "copy" | "copy_path" => "copy_file",
        "mv" | "move" | "rename" | "rename_file" | "move_path" => "move_file",
        "delete" | "remove" | "remove_file" | "delete_file" | "delete_folder" | "trash" => "delete_path",
        "grep" | "search" | "find" | "find_in_files" | "search_code" => "search_files",
        "bash" | "shell" | "run" | "exec" | "execute" | "execute_command" | "terminal"
        | "run_command" | "shell_command" => "terminal_exec",
        "spawn" | "start_process" | "background_command" => "terminal_spawn",
        "ask" | "ask_user_for_help" | "request_user" | "request_help" | "handoff"
        | "request_intervention" => "ask_user",
        "login" | "log_in" | "signin" | "sign_in_to" | "log_in_to" => "sign_in",
        "signup" | "register" | "create_account" | "sign_up_for" => "sign_up",
        "open_app" | "start_app" | "open_program" | "start_program" | "run_app" | "launch"
        | "open_application" | "start_application" => "launch_app",
        "screenshot_screen" | "look_at_screen" | "screen" | "observe_desktop" | "see_screen"
        | "look_screen" => "observe_screen",
        "click_screen" | "desktop_click" | "mouse_click" | "click_desktop" => "click_at",
        "doubleclick" | "dblclick" | "double_click_at" => "double_click",
        "mouse_over" | "hover_over" | "mouseover" | "move_mouse" => "hover",
        "type_screen" | "type_desktop" | "desktop_type" | "type_on_computer" => "type_on_screen",
        "press_screen" | "press_key_screen" | "desktop_press" | "hotkey_screen" => "press_on_screen",
        "done" | "complete" | "finish_task" | "task_complete" => "finish",
        other => other,
    }
    .to_string()
}

fn take_string(map: &mut Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = map.remove(*key) {
            if let Some(text) = value.as_str() {
                return Some(text.to_string());
            }
            if let Some(number) = value.as_i64() {
                return Some(number.to_string());
            }
            if !value.is_null() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn set_if_missing(map: &mut Map<String, Value>, key: &str, value: Value) {
    let missing = map
        .get(key)
        .map(|v| v.is_null())
        .unwrap_or(true);
    if missing {
        map.insert(key.to_string(), value);
    }
}

fn normalize_action(action: &mut Value) -> Result<(), String> {
    let Some(map) = action.as_object_mut() else {
        return Err("action must be a JSON object".to_string());
    };
    let tool = take_string(map, &["tool", "tool_name", "name", "type", "action_type"])
        .or_else(|| take_string(map, &["action"]))
        .ok_or_else(|| "action object has no tool name".to_string())?;
    let tool = canonical_tool(&tool);
    map.insert("tool".to_string(), Value::String(tool.clone()));

    // Common reference aliases.
    if !map.contains_key("ref") {
        if let Some(reference) = take_string(
            map,
            &["ref_id", "element_id", "element", "target_ref", "id", "selector", "target"],
        ) {
            map.insert("ref".to_string(), Value::String(reference));
        }
    }
    if !map.contains_key("tab_id") {
        if let Some(tab) = take_string(map, &["tab", "tabid"]) {
            map.insert("tab_id".to_string(), Value::String(tab));
        }
    }

    let required_string = |map: &mut Map<String, Value>, key: &str| {
        set_if_missing(map, key, Value::String(String::new()));
        if map.get(key).map(|v| v.is_null()).unwrap_or(false) {
            map.insert(key.to_string(), Value::String(String::new()));
        }
    };

    match tool.as_str() {
        "observe" => {
            if let Some(mode) = map.get("mode").and_then(|v| v.as_str()).map(str::to_lowercase) {
                let mode = match mode.as_str() {
                    "full" | "detailed" => "full",
                    _ => "compact",
                };
                map.insert("mode".to_string(), Value::String(mode.to_string()));
            }
        }
        "navigate" => {
            if let Some(url) = take_string(map, &["url", "href", "link", "address"]) {
                map.insert("url".to_string(), Value::String(url));
            }
            required_string(map, "url");
            required_string(map, "tab_id");
        }
        "open_tab" => {
            if let Some(url) = take_string(map, &["url", "href", "link", "address"]) {
                map.insert("url".to_string(), Value::String(url));
            }
            required_string(map, "url");
        }
        "close_tab" => required_string(map, "tab_id"),
        "click" => {
            required_string(map, "tab_id");
            required_string(map, "ref");
        }
        "double_click" | "hover" => {
            required_string(map, "tab_id");
            required_string(map, "ref");
        }
        "type_text" => {
            required_string(map, "tab_id");
            required_string(map, "ref");
            if let Some(text) = take_string(map, &["text", "value", "content", "input"]) {
                map.insert("text".to_string(), Value::String(text));
            }
            required_string(map, "text");
        }
        "press" => {
            required_string(map, "tab_id");
            if let Some(key) = take_string(map, &["key", "key_name", "text", "value"]) {
                map.insert("key".to_string(), Value::String(key));
            }
            required_string(map, "key");
        }
        "scroll" => {
            required_string(map, "tab_id");
            if !map.contains_key("delta_y") {
                let delta = take_string(map, &["delta", "amount", "pixels", "y", "delta_y"]);
                let parsed = delta
                    .and_then(|d| d.parse::<f64>().ok())
                    .unwrap_or(600.0);
                map.insert(
                    "delta_y".to_string(),
                    Value::Number(serde_json::Number::from(parsed as i64)),
                );
            }
        }
        "select_option" => {
            required_string(map, "tab_id");
            required_string(map, "ref");
            if let Some(value) = take_string(map, &["value", "option", "label", "text"]) {
                map.insert("value".to_string(), Value::String(value));
            }
            required_string(map, "value");
        }
        "upload_file" => {
            required_string(map, "tab_id");
            required_string(map, "ref");
            if let Some(path) = take_string(map, &["path", "file", "file_path", "filename"]) {
                map.insert("path".to_string(), Value::String(path));
            }
            required_string(map, "path");
        }
        "download" => {
            required_string(map, "tab_id");
            required_string(map, "ref");
        }
        "extract_text" => {
            required_string(map, "tab_id");
            required_string(map, "ref");
        }
        "screenshot" => required_string(map, "tab_id"),
        "wait" => {
            if !map.contains_key("ms") {
                let had_seconds = map.contains_key("seconds");
                let ms = take_string(map, &["ms", "milliseconds", "duration", "seconds"])
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(500.0);
                let ms = if had_seconds { ms * 1000.0 } else { ms };
                map.insert(
                    "ms".to_string(),
                    Value::Number(serde_json::Number::from(ms.clamp(0.0, 30_000.0) as u64)),
                );
            }
        }
        "read_file" => {
            if let Some(path) = take_string(map, &["path", "file", "file_path", "filename"]) {
                map.insert("path".to_string(), Value::String(path));
            }
            required_string(map, "path");
        }
        "write_file" => {
            if let Some(path) = take_string(map, &["path", "file", "file_path", "filename"]) {
                map.insert("path".to_string(), Value::String(path));
            }
            required_string(map, "path");
            if let Some(content) = take_string(map, &["content", "text", "data"]) {
                map.insert("content".to_string(), Value::String(content));
            }
            required_string(map, "content");
        }
        "edit_file" => {
            for (key, names) in [
                ("path", &["path", "file", "file_path", "filename"][..]),
                ("old_text", &["old_text", "old", "old_string", "old_str", "find", "search"][..]),
                ("new_text", &["new_text", "new", "new_string", "new_str", "replace", "replacement"][..]),
            ] {
                // An edit without its new text would quietly delete the old one.
                let text = take_string(map, names)
                    .ok_or_else(|| format!("edit_file needs '{key}' (new_text may be empty to delete the passage)"))?;
                map.insert(key.to_string(), Value::String(text));
            }
        }
        "search_files" => {
            if let Some(query) = take_string(map, &["query", "pattern", "text", "regex"]) {
                map.insert("query".to_string(), Value::String(query));
            }
            required_string(map, "query");
        }
        "terminal_exec" | "terminal_spawn" => {
            if let Some(command) = take_string(map, &["command", "cmd", "script", "code"]) {
                map.insert("command".to_string(), Value::String(command));
            }
            required_string(map, "command");
        }
        "terminal_write" => {
            required_string(map, "job_id");
            required_string(map, "text");
        }
        "terminal_read" | "terminal_kill" => {
            if tool == "terminal_kill" {
                required_string(map, "job_id");
            }
        }
        "ask_user" => {
            if let Some(message) = take_string(map, &["message", "question", "prompt", "text"]) {
                map.insert("message".to_string(), Value::String(message));
            }
            required_string(map, "message");
            let reason = take_string(map, &["reason", "kind", "type"])
                .unwrap_or_else(|| "user_choice".to_string())
                .to_lowercase();
            let reason = match reason.as_str() {
                "login" | "auth" | "authentication" | "sign_in" => "login",
                "computer" | "computer_access" | "access" | "outside_workspace" => "computer_access",
                "captcha" | "cloudflare" | "challenge" | "anti_bot" | "bot_check" => "captcha",
                "permission" | "approval" | "confirm" | "confirmation" => "permission",
                "missing_tab" | "tab" | "no_tab" => "missing_tab",
                "ui" | "navigation" | "navigate" => "ui_navigation",
                _ => "user_choice",
            };
            map.insert("reason".to_string(), Value::String(reason.to_string()));
        }
        "finish" => {
            if let Some(message) = take_string(map, &["message", "summary", "result", "answer", "text"]) {
                map.insert("message".to_string(), Value::String(message));
            }
            required_string(map, "message");
        }
        "sign_in" => {
            required_string(map, "tab_id");
            if let Some(mode) = take_string(map, &["mode", "kind", "type"]) {
                let lower = mode.to_lowercase();
                let mode = if ["sign_up", "signup", "register", "new_account", "new", "create"].contains(&lower.as_str()) {
                    "sign_up"
                } else {
                    "login"
                };
                map.insert("mode".to_string(), Value::String(mode.to_string()));
            }
        }
        "sign_up" => required_string(map, "tab_id"),
        "launch_app" => {
            if let Some(command) = take_string(map, &["command", "app", "application", "program", "name", "cmd"]) {
                map.insert("command".to_string(), Value::String(command));
            }
            required_string(map, "command");
            match map.get("args") {
                Some(Value::Array(items)) => {
                    let args: Vec<Value> = items
                        .iter()
                        .map(|v| match v {
                            Value::String(text) => Value::String(text.clone()),
                            other => Value::String(other.to_string()),
                        })
                        .collect();
                    map.insert("args".to_string(), Value::Array(args));
                }
                Some(Value::String(text)) => {
                    let args: Vec<Value> = text.split_whitespace().map(|w| Value::String(w.to_string())).collect();
                    map.insert("args".to_string(), Value::Array(args));
                }
                _ => {
                    map.insert("args".to_string(), Value::Array(vec![]));
                }
            }
        }
        "observe_screen" => {}
        "click_at" => {
            if let Some(cell) = take_string(map, &["cell", "grid", "position", "at", "target", "point"]) {
                map.insert("cell".to_string(), Value::String(cell));
            }
            for key in ["x", "y"] {
                if let Some(text) = map.get(key).and_then(|v| v.as_str()).map(str::to_string) {
                    if let Ok(n) = text.trim().parse::<f64>() {
                        map.insert(key.to_string(), json!(n));
                    }
                }
            }
            if let Some(button) = take_string(map, &["button", "mouse_button"]) {
                let lower = button.to_lowercase();
                let button = match lower.as_str() {
                    "right" | "secondary" => "right",
                    "middle" => "middle",
                    _ => "left",
                };
                map.insert("button".to_string(), Value::String(button.to_string()));
            }
            if !map.contains_key("double") {
                let double = map.get("double_click").and_then(|v| v.as_bool()).unwrap_or(false);
                map.insert("double".to_string(), Value::Bool(double));
            }
            if map.get("cell").map(|v| v.as_str().map(|s| s.trim().is_empty()).unwrap_or(true)).unwrap_or(true)
                && !(map.get("x").and_then(|v| v.as_f64()).is_some() && map.get("y").and_then(|v| v.as_f64()).is_some())
            {
                return Err("click_at needs a grid cell from the last screen picture (for example \"C4\") or x and y from 0 to 1".to_string());
            }
        }
        "type_on_screen" => {
            if let Some(text) = take_string(map, &["text", "value", "content", "input"]) {
                map.insert("text".to_string(), Value::String(text));
            }
            required_string(map, "text");
            if !map.contains_key("submit") {
                map.insert("submit".to_string(), Value::Bool(false));
            }
        }
        "press_on_screen" => {
            if let Some(key) = take_string(map, &["key", "keys", "shortcut", "key_name", "text"]) {
                map.insert("key".to_string(), Value::String(key));
            }
            required_string(map, "key");
        }
        "list_dir" => {
            if map.get("path").map(|v| v.is_null()).unwrap_or(true) {
                if let Some(path) = take_string(map, &["folder", "dir", "directory", "file"]) {
                    map.insert("path".to_string(), Value::String(path));
                }
            }
        }
        "copy_file" | "move_file" => {
            if let Some(from) = take_string(map, &["from", "source", "src", "path", "old_path"]) {
                map.insert("from".to_string(), Value::String(from));
            }
            if let Some(to) = take_string(map, &["to", "destination", "dest", "dst", "new_path", "new_name", "target"]) {
                map.insert("to".to_string(), Value::String(to));
            }
            required_string(map, "from");
            required_string(map, "to");
        }
        "delete_path" => {
            if let Some(path) = take_string(map, &["path", "file", "folder", "target", "name"]) {
                map.insert("path".to_string(), Value::String(path));
            }
            required_string(map, "path");
        }
        "list_tabs" | "list_files" | "terminal_list_jobs" => {}
        other => {
            return Err(format!(
                "unknown tool '{other}'. Supported tools: observe, navigate, open_tab, close_tab, list_tabs, click, double_click, hover, type_text, press, scroll, select_option, upload_file, download, extract_text, screenshot, wait, read_file, write_file, edit_file, list_files, search_files, terminal_exec, terminal_spawn, terminal_write, terminal_read, terminal_list_jobs, terminal_kill, list_dir, copy_file, move_file, delete_path, sign_in, sign_up, observe_screen, click_at, type_on_screen, press_on_screen, launch_app, ask_user, finish"
            ));
        }
    }
    Ok(())
}

fn normalize_expected_outcome(value: &mut Value, purpose: &str) {
    if let Some(text) = value.as_str().map(str::to_string) {
        *value = json!({ "kind": "custom", "description": text });
    }
    let Some(map) = value.as_object_mut() else {
        return;
    };
    let kind = take_string(map, &["kind", "type", "outcome"])
        .unwrap_or_else(|| "state_changed".to_string())
        .to_lowercase();
    let kind = match kind.as_str() {
        "state_change" | "changed" | "change" | "state_changed" => "state_changed",
        "visible" | "element_appears" | "element_visible" => "element_visible",
        "text" | "text_present" | "content_present" => "text_present",
        "dialog" | "modal" | "dialog_visible" => "dialog_visible",
        "url" | "url_contains" | "navigated" => "url_contains",
        "value" | "value_changed" => "value_changed",
        "download" | "download_started" | "file_downloaded" => "download_started",
        "navigation" | "navigation_completed" | "page_loaded" => "navigation_completed",
        _ => "custom",
    };
    map.insert("kind".to_string(), Value::String(kind.to_string()));
    if !map.contains_key("description") || map.get("description").map(|v| v.is_null()).unwrap_or(true) {
        map.insert("description".to_string(), Value::String(purpose.to_string()));
    }
    if let Some(target) = map.get_mut("target") {
        if !target.is_string() && !target.is_null() {
            *target = Value::String(target.to_string());
        }
    }
    if let Some(keywords) = map.get_mut("evidence_keywords") {
        string_array(keywords);
    }
}

fn normalize_updates(value: &mut Value, kind: &str) {
    if let Some(map) = value.as_object().cloned() {
        let mut array = Vec::new();
        for (id, item) in map {
            match item {
                Value::Bool(done) => {
                    if kind == "requirement" {
                        array.push(json!({ "id": id, "satisfied": done }));
                    } else {
                        array.push(json!({ "id": id, "completed": done }));
                    }
                }
                Value::String(evidence) => {
                    if kind == "requirement" {
                        array.push(json!({ "id": id, "satisfied": true, "evidence": evidence }));
                    } else {
                        array.push(json!({ "id": id, "completed": true, "evidence": evidence }));
                    }
                }
                Value::Object(mut obj) => {
                    obj.insert("id".to_string(), Value::String(id));
                    array.push(Value::Object(obj));
                }
                _ => {}
            }
        }
        *value = Value::Array(array);
    }
    if let Some(items) = value.as_array_mut() {
        for item in items.iter_mut() {
            if let Some(map) = item.as_object_mut() {
                ensure_id(map, if kind == "requirement" { "r" } else { "d" });
            }
        }
    }
}

fn clamp_score(value: f32) -> f32 {
    if value > 1.0 {
        (value / 100.0).clamp(0.0, 1.0)
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// Normalize a raw decision JSON object into a parseable `BrainDecision`.
pub fn normalize_decision(mut value: Value) -> Value {
    normalize_keys(&mut value);
    let Some(obj) = value.as_object_mut() else {
        return value;
    };

    // Top-level tool format: {"tool": "...", ...} -> {"action": {...}}
    let action_missing = obj
        .get("action")
        .map(|a| a.is_null())
        .unwrap_or(true);
    if action_missing {
        let tool = take_string(obj, &["tool", "tool_name", "action_name"]);
        if let Some(tool) = tool {
            let mut action = Map::new();
            action.insert("tool".to_string(), Value::String(tool));
            for alias in ["args", "arguments", "input", "action_input", "parameters"] {
                if let Some(Value::Object(args)) = obj.remove(alias) {
                    for (k, v) in args {
                        action.insert(k, v);
                    }
                }
            }
            let known: &[&str] = &[
                "turn",
                "state_assessment",
                "plan_update",
                "purpose",
                "expected_outcome",
                "evidence_needed",
                "uncertainty",
                "confidence",
                "facts",
                "requirement_updates",
                "deliverable_updates",
                "resolve_blockers",
                "blocker",
                "complete_step",
                "note",
                "thought",
                "reasoning",
                "action",
            ];
            let keys: Vec<String> = obj.keys().cloned().collect();
            for key in keys {
                if known.contains(&key.as_str()) {
                    continue;
                }
                if let Some(v) = obj.remove(&key) {
                    action.insert(key, v);
                }
            }
            obj.insert("action".to_string(), Value::Object(action));
        }
    }

    // Common top-level aliases.
    for (from, to) in [
        ("expected", "expected_outcome"),
        ("expectation", "expected_outcome"),
        ("evidence", "evidence_needed"),
        ("state", "state_assessment"),
        ("assessment", "state_assessment"),
        ("completed_step", "complete_step"),
    ] {
        if !obj.contains_key(to) {
            if let Some(value) = obj.remove(from) {
                obj.insert(to.to_string(), value);
            }
        }
    }

    if let Some(facts) = obj.get_mut("facts") {
        normalize_fact_items(facts);
    }
    if let Some(value) = obj.get_mut("requirement_updates") {
        normalize_updates(value, "requirement");
    }
    if let Some(value) = obj.get_mut("deliverable_updates") {
        normalize_updates(value, "deliverable");
    }
    if let Some(value) = obj.get_mut("resolve_blockers") {
        string_array(value);
    }
    if let Some(value) = obj.get_mut("evidence_needed") {
        string_array(value);
    }
    if let Some(plan_update) = obj.get_mut("plan_update") {
        if let Some(map) = plan_update.as_object_mut() {
            if let Some(value) = map.get_mut("replace_pending") {
                normalize_plan_drafts(value);
            }
            for key in ["complete", "invalidate"] {
                if let Some(value) = map.get_mut(key) {
                    string_array(value);
                }
            }
        }
    }
    if let Some(blocker) = obj.get_mut("blocker") {
        if let Some(text) = blocker.as_str().map(str::to_string) {
            *blocker = json!({
                "description": text,
                "kind": "other",
                "requires_user": true
            });
        }
        if let Some(map) = blocker.as_object_mut() {
            ensure_string(map, "description", "");
            if let Some(kind) = map.get_mut("kind") {
                if let Some(text) = kind.as_str().map(|s| s.to_lowercase()) {
                    let mapped = match text.as_str() {
                        "auth" | "login" | "authentication" => "authentication",
                        "captcha" | "cloudflare" | "challenge" | "anti_bot" => "captcha",
                        "permission" | "approval" => "permission",
                        "missing_app" | "missing_application" => "missing_application",
                        "missing_info" | "missing_information" => "missing_information",
                        "dialog" | "unexpected_dialog" => "unexpected_dialog",
                        "network" | "offline" => "network",
                        "policy" | "blocked" => "policy",
                        _ => "other",
                    };
                    *kind = Value::String(mapped.to_string());
                }
            }
        }
    }

    let purpose = obj
        .get("purpose")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if let Some(expected) = obj.get_mut("expected_outcome") {
        if !expected.is_null() {
            normalize_expected_outcome(expected, &purpose);
        }
    }

    if let Some(action) = obj.get_mut("action") {
        if !action.is_null() {
            if action.is_string() {
                let text = action.as_str().unwrap_or("").to_string();
                *action = json!({ "tool": text });
            }
            if let Err(err) = normalize_action(action) {
                obj.insert("__error".to_string(), Value::String(err));
            }
        }
    }

    for key in ["uncertainty", "confidence"] {
        if let Some(value) = obj.get_mut(key) {
            if let Some(number) = value.as_f64() {
                *value = json!(clamp_score(number as f32));
            } else if let Some(text) = value.as_str() {
                if let Ok(number) = text.trim_end_matches('%').parse::<f64>() {
                    let score = if text.ends_with('%') {
                        (number / 100.0) as f32
                    } else {
                        number as f32
                    };
                    *value = json!(clamp_score(score));
                }
            }
        }
    }
    value
}

fn is_mutating_action(action: &ComputerAction) -> bool {
    crate::permissions::action_is_mutating(action)
}

/// Fill tab defaults from the world so the brain may omit the active tab id.
pub fn fill_action_defaults(action: &mut ComputerAction, world: &WorldState) {
    let default_tab = world.active_or_first_tab();
    let fix = |value: &mut String| {
        if value.trim().is_empty() || value == "active" || value == "current" {
            if let Some(tab) = &default_tab {
                *value = tab.clone();
            }
        }
    };
    match action {
        ComputerAction::Navigate { tab_id, .. }
        | ComputerAction::Click { tab_id, .. }
        | ComputerAction::DoubleClick { tab_id, .. }
        | ComputerAction::Hover { tab_id, .. }
        | ComputerAction::TypeText { tab_id, .. }
        | ComputerAction::Press { tab_id, .. }
        | ComputerAction::SelectOption { tab_id, .. }
        | ComputerAction::UploadFile { tab_id, .. }
        | ComputerAction::Download { tab_id, .. }
        | ComputerAction::ExtractText { tab_id, .. }
        | ComputerAction::Screenshot { tab_id }
        | ComputerAction::CloseTab { tab_id } => fix(tab_id),
        ComputerAction::Scroll { tab_id, .. } => fix(tab_id),
        ComputerAction::Observe { tab_id, .. } | ComputerAction::Wait { tab_id, .. } => {
            if let Some(id) = tab_id {
                fix(id);
            }
        }
        _ => {}
    }
    match action {
        ComputerAction::Click { ref_id, .. }
        | ComputerAction::DoubleClick { ref_id, .. }
        | ComputerAction::Hover { ref_id, .. }
        | ComputerAction::TypeText { ref_id, .. }
        | ComputerAction::SelectOption { ref_id, .. }
        | ComputerAction::UploadFile { ref_id, .. }
        | ComputerAction::Download { ref_id, .. }
        | ComputerAction::ExtractText { ref_id, .. } => {
            *ref_id = Observation::norm_ref(ref_id);
        }
        ComputerAction::Scroll { ref_id, .. } => {
            if let Some(id) = ref_id {
                *id = Observation::norm_ref(id);
            }
        }
        _ => {}
    }
}

fn validate_decision(mut decision: BrainDecision) -> Result<BrainDecision, String> {
    decision.uncertainty = clamp_score(decision.uncertainty);
    decision.confidence = clamp_score(decision.confidence);

    if let Some(action) = &decision.action {
        if is_mutating_action(action) && decision.expected_outcome.is_none() {
            decision.expected_outcome = Some(ExpectedOutcome {
                kind: OutcomeKind::StateChanged,
                description: if decision.purpose.trim().is_empty() {
                    format!("the state changes after {}", action.tool_name())
                } else {
                    decision.purpose.clone()
                },
                target: None,
                evidence_keywords: Vec::new(),
            });
        }
    }
    if let Some(expected) = &mut decision.expected_outcome {
        if expected.description.trim().is_empty() {
            expected.description = if decision.purpose.trim().is_empty() {
                "the expected state is reached".to_string()
            } else {
                decision.purpose.clone()
            };
        }
    }
    if let Some(action) = &mut decision.action {
        match action {
            ComputerAction::Finish { message } if message.trim().is_empty() => {
                *message = if decision.purpose.trim().is_empty() {
                    "Task finished.".to_string()
                } else {
                    decision.purpose.clone()
                };
            }
            ComputerAction::AskUser { message, .. } if message.trim().is_empty() => {
                *message = if decision.purpose.trim().is_empty() {
                    "I need your input to continue.".to_string()
                } else {
                    decision.purpose.clone()
                };
            }
            _ => {}
        }
    }
    let has_metadata = decision.plan_update.is_some()
        || !decision.facts.is_empty()
        || !decision.requirement_updates.is_empty()
        || !decision.deliverable_updates.is_empty()
        || !decision.resolve_blockers.is_empty()
        || decision.blocker.is_some()
        || decision.complete_step.is_some();
    if decision.action.is_none() && !has_metadata {
        return Err(
            "the decision has neither an action nor any state updates (facts/plan/requirements)"
                .to_string(),
        );
    }
    Ok(decision)
}


// ---------------------------------------------------------------------------
// Prose fallback: when a chat answers in plain words instead of JSON,
// interpret the words. A chat that explains, lists steps, names a page
// element `[e5]`, quotes text to type, or shows a code block can still
// drive actions — the reply is turned into the same decision/analysis
// structures the JSON protocol produces. When nothing sensible matches,
// the original JSON error is returned so the repair retry still fires.
// ---------------------------------------------------------------------------

fn prose_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn prose_goal_analysis(text: &str) -> Option<GoalAnalysis> {
    if text.trim().chars().count() < 20 {
        return None;
    }
    let lines = prose_lines(text);
    let mut steps: Vec<PlanStepDraft> = Vec::new();
    for line in &lines {
        let t = line.trim_start_matches('#').trim();
        let stripped = t
            .strip_prefix("- ")
            .or_else(|| t.strip_prefix("* "))
            .or_else(|| t.strip_prefix("• "))
            .map(str::to_string)
            .or_else(|| {
                let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
                if digits > 0 {
                    let rest = &t[digits..];
                    rest.strip_prefix(". ")
                        .or_else(|| rest.strip_prefix(") "))
                        .map(str::to_string)
                } else {
                    None
                }
            });
        if let Some(s) = stripped {
            let s = s.trim();
            if s.len() >= 3 {
                steps.push(PlanStepDraft {
                    title: clip_chars(s, 160),
                    ..Default::default()
                });
            }
        }
        if steps.len() >= 12 {
            break;
        }
    }
    let objective = lines
        .iter()
        .find(|l| !l.starts_with('#') && !l.starts_with("- ") && !l.starts_with("* "))
        .map(|l| {
            clip_chars(
                l.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ')')
                    .trim(),
                240,
            )
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Complete the request".to_string());
    if steps.is_empty() {
        steps.push(PlanStepDraft {
            title: clip_chars(&objective, 160),
            ..Default::default()
        });
    }
    Some(GoalAnalysis {
        task_spec: TaskSpec::new(objective),
        initial_plan: steps,
        needs_clarification: false,
        clarification_questions: Vec::new(),
        reply: None,
    })
}

fn is_ref_token(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0] == b'e' && b[1..].iter().all(|c| c.is_ascii_digit())
}

/// The first element reference in the text: `[e12]` preferred, then a
/// standalone `e12` word. Returns the token and its byte position.
fn first_ref(text: &str) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b']' && j > i + 1 {
                let tok = &text[i + 1..j];
                if is_ref_token(tok) {
                    return Some((tok.to_string(), i));
                }
            }
        }
        i += 1;
    }
    let mut start = 0usize;
    for (idx, ch) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        if ch.is_whitespace() {
            let w = text[start..idx].trim_matches(|c: char| !c.is_alphanumeric());
            if is_ref_token(w) {
                return Some((w.to_string(), start));
            }
            start = idx + ch.len_utf8();
        }
    }
    None
}

fn element_exists(world: &WorldState, ref_id: &str) -> bool {
    let want = Observation::norm_ref(ref_id);
    world
        .last_observation
        .as_ref()
        .is_some_and(|o| o.elements.iter().any(|e| Observation::norm_ref(&e.id) == want))
}

fn search_box(world: &WorldState) -> Option<String> {
    let o = world.last_observation.as_ref()?;
    o.elements
        .iter()
        .find(|e| {
            let role = e.role.to_lowercase();
            let it = e.input_type.clone().unwrap_or_default().to_lowercase();
            role.contains("search") || role.contains("textbox") || it == "search"
        })
        .map(|e| e.id.clone())
}

fn quoted_text(text: &str) -> Option<String> {
    for q in ['"', '\''] {
        if let Some(a) = text.find(q) {
            let rest = &text[a + q.len_utf8()..];
            if let Some(b) = rest.find(q) {
                let s = &rest[..b];
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

fn fenced_block(text: &str) -> Option<(String, String)> {
    let start = text.find("```")?;
    let rest = &text[start + 3..];
    let nl = rest.find('\n')?;
    let lang = rest[..nl].trim().to_string();
    let body = &rest[nl + 1..];
    let end = body.find("```")?;
    Some((lang, body[..end].trim_end().to_string()))
}

fn first_url(text: &str) -> Option<String> {
    for cand in text.split_whitespace() {
        let c = cand.trim_matches(|ch| matches!(ch, '"' | '\'' | '`' | '(' | ')' | '<' | '>' | ',' | ';' | ':'));
        if c.starts_with("http://") || c.starts_with("https://") {
            return Some(c.trim_end_matches('.').to_string());
        }
    }
    None
}

fn path_token(text: &str) -> Option<String> {
    for cand in text.split_whitespace() {
        let c = cand.trim_matches(|ch| matches!(ch, '"' | '\'' | '`' | '(' | ')' | '<' | '>' | ',' | ';' | ':'));
        if c.contains('/') || c.contains('.') {
            let ext = c.rsplit('.').next().unwrap_or("");
            if [
                "rs", "py", "md", "txt", "json", "toml", "html", "css", "js", "ts", "go", "java",
                "sh",
            ]
            .contains(&ext)
                && !c.starts_with("http")
            {
                return Some(c.to_string());
            }
        }
    }
    None
}

fn path_token_before_fence(text: &str) -> Option<String> {
    let upto = text.find("```").map(|i| &text[..i]).unwrap_or(text);
    for line in upto.lines().rev().take(3) {
        if let Some(p) = path_token(line) {
            return Some(p);
        }
    }
    None
}

fn search_term(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    for mark in ["search for ", "search the web for "] {
        if let Some(i) = lower.find(mark) {
            let rest = &text[i + mark.len()..];
            let line = rest
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if !line.is_empty() {
                return Some(clip_chars(line, 200));
            }
        }
    }
    None
}

fn backtick_command(text: &str) -> Option<String> {
    let mut it = text.split('`');
    it.next()?;
    let cmd = it.next()?.trim();
    if !cmd.is_empty() && !cmd.contains('\n') {
        Some(cmd.to_string())
    } else {
        None
    }
}

/// Interpret a plain-prose chat reply as the next action. The first
/// recognisable pattern wins, in this order: fenced code (write the named
/// file, or run it as a shell command), open a named URL, click/type a
/// referenced element, press Enter, search for a term, read a named file,
/// run a backticked command, extract page text, or finish.
fn prose_decision(text: &str, world: &WorldState) -> Option<BrainDecision> {
    let lower = text.to_lowercase();
    let purpose = prose_lines(text)
        .first()
        .map(|l| clip_chars(l, 160))
        .unwrap_or_else(|| "From the chat's reply".to_string());
    let mk = |action: ComputerAction| BrainDecision {
        purpose: purpose.clone(),
        action: Some(action),
        confidence: 0.35,
        uncertainty: 0.65,
        ..Default::default()
    };

    if let Some((lang, body)) = fenced_block(text) {
        let lang = lang.to_lowercase();
        if matches!(lang.as_str(), "sh" | "bash" | "shell" | "zsh" | "console") {
            return Some(mk(ComputerAction::TerminalExec {
                command: body,
                timeout_ms: None,
                allow_outside_workspace: None,
                background: None,
            }));
        }
        if let Some(path) = path_token_before_fence(text) {
            return Some(mk(ComputerAction::WriteFile {
                path,
                content: body,
            }));
        }
    }

    if let Some(url) = first_url(text) {
        if ["open", "visit", "go to", "navigate", "browse"]
            .iter()
            .any(|v| lower.contains(v))
        {
            return Some(mk(ComputerAction::OpenTab {
                url,
                name: None,
            }));
        }
    }

    let tab = world.active_or_first_tab()?;

    if let Some((ref_id, at)) = first_ref(text) {
        if element_exists(world, &ref_id) {
            let before = text[..at].to_lowercase();
            let window: String = before
                .chars()
                .skip(before.chars().count().saturating_sub(80))
                .collect();
            let typing = window.contains("type")
                || window.contains("enter")
                || window.contains("write");
            let clicking = window.contains("click")
                || window.contains("press")
                || window.contains("open")
                || window.contains("select");
            let hovering = window.contains("hover")
                || window.contains("mouse over")
                || window.contains("move the mouse")
                || window.contains("move your mouse");
            if hovering && !typing {
                return Some(mk(ComputerAction::Hover {
                    tab_id: tab.clone(),
                    ref_id,
                }));
            }
            if typing {
                if let Some(typed) = quoted_text(text) {
                    return Some(mk(ComputerAction::TypeText {
                        tab_id: tab.clone(),
                        ref_id,
                        text: typed,
                    }));
                }
            }
            if clicking {
                if window.contains("double") {
                    return Some(mk(ComputerAction::DoubleClick {
                        tab_id: tab.clone(),
                        ref_id,
                    }));
                }
                return Some(mk(ComputerAction::Click {
                    tab_id: tab.clone(),
                    ref_id,
                }));
            }
            if let Some(typed) = quoted_text(text) {
                return Some(mk(ComputerAction::TypeText {
                    tab_id: tab.clone(),
                    ref_id,
                    text: typed,
                }));
            }
            return Some(mk(ComputerAction::Click {
                tab_id: tab,
                ref_id,
            }));
        }
    }

    if lower.contains("press enter") || lower.contains("hit enter") {
        return Some(mk(ComputerAction::Press {
            tab_id: tab.clone(),
            key: "Enter".into(),
        }));
    }

    if let Some(term) = search_term(text) {
        if let Some(el) = search_box(world) {
            return Some(mk(ComputerAction::TypeText {
                tab_id: tab.clone(),
                ref_id: el,
                text: term,
            }));
        }
    }

    if lower.contains("read") {
        if let Some(path) = path_token(text) {
            return Some(mk(ComputerAction::ReadFile { path }));
        }
    }

    if lower.contains("run ") {
        if let Some(cmd) = backtick_command(text) {
            return Some(mk(ComputerAction::TerminalExec {
                command: cmd,
                timeout_ms: None,
                allow_outside_workspace: None,
                background: None,
            }));
        }
    }

    if lower.contains("extract") || lower.contains("read the page") {
        if let Some(id) = world
            .last_observation
            .as_ref()
            .and_then(|o| o.elements.first().map(|e| e.id.clone()))
        {
            return Some(mk(ComputerAction::ExtractText {
                tab_id: tab.clone(),
                ref_id: id,
            }));
        }
    }

    if ["task complete", "task is complete", "all steps are complete", "all done", "finished"]
        .iter()
        .any(|m| lower.contains(m))
    {
        return Some(mk(ComputerAction::Finish {
            message: clip_chars(text.trim(), 300),
        }));
    }

    None
}

/// Parse a brain decision from free-form model output.
pub fn parse_decision(text: &str, world: &WorldState) -> Result<BrainDecision, String> {
    let value = match extract_json_object(text) {
        Ok(value) => value,
        Err(json_error) => {
            // Not JSON at all: interpret the prose reply instead of
            // failing. If that also finds nothing, the JSON error is
            // returned so the repair retry explains the expected format.
            return match prose_decision(text, world) {
                Some(mut decision) => {
                    if let Some(action) = &mut decision.action {
                        fill_action_defaults(action, world);
                    }
                    match validate_decision(decision) {
                        Ok(valid) => Ok(valid),
                        Err(_) => Err(json_error),
                    }
                }
                None => Err(json_error),
            };
        }
    };
    let mut value = normalize_decision(value);
    if let Some(error) = value
        .as_object_mut()
        .and_then(|obj| obj.remove("__error"))
        .and_then(|v| v.as_str().map(str::to_string))
    {
        return Err(error);
    }
    let mut decision: BrainDecision = serde_json::from_value(value)
        .map_err(|err| format!("decision does not match the protocol: {err}"))?;
    if let Some(action) = &mut decision.action {
        fill_action_defaults(action, world);
    }
    validate_decision(decision)
}

/// Parse an intent analysis from free-form model output.
pub fn parse_goal_analysis(text: &str) -> Result<GoalAnalysis, String> {
    let value = match extract_json_object(text) {
        Ok(value) => value,
        Err(json_error) => {
            // A chat that answered in plain words with a step list still
            // gives us a usable plan (see prose_goal_analysis).
            return prose_goal_analysis(text).ok_or(json_error);
        }
    };
    let value = normalize_goal_analysis(value);
    serde_json::from_value(value)
        .map_err(|err| format!("intent analysis does not match the protocol: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::baseline_spec;

    fn world() -> WorldState {
        let spec = baseline_spec("Find a laptop");
        let plan = GoalGraph::from_drafts("g", crate::intent::baseline_plan(&spec));
        let mut permissions = PermissionState::default();
        permissions
            .tabs
            .push(TabPermission::new("tab1", "Shop", "https://shop.example"));
        let mut world = WorldState::new("t", "goal", spec, plan, permissions);
        world.environment.active_tab_id = Some("tab1".into());
        world
    }

    fn world_with_elements() -> WorldState {
        let mut w = world();
        let el = |id: &str, role: &str, tag: &str, label: &str, input_type: Option<&str>| UIElement {
            id: id.into(),
            role: role.into(),
            label: label.into(),
            text: String::new(),
            value: None,
            placeholder: None,
            href: None,
            src: None,
            tag: tag.into(),
            input_type: input_type.map(str::to_string),
            bounds: Bounds {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 20.0,
            },
            visible: true,
            enabled: true,
            checked: None,
            selected: None,
            expanded: None,
            readonly: false,
            secret: false,
            identifier: None,
            region: None,
            context: None,
            sources: vec![],
            confidence: 0.9,
            spatial: SpatialRelations::default(),
        };
        w.last_observation = Some(Observation {
            id: "o1".into(),
            tab_id: "tab1".into(),
            url: "https://shop.example/".into(),
            title: "Shop".into(),
            captured_at: chrono::Utc::now(),
            viewport: Viewport {
                width: 1280.0,
                height: 800.0,
            },
            scroll: ScrollOffset::default(),
            elements: vec![
                el("e5", "textbox", "input", "Search", Some("search")),
                el("e2", "button", "button", "Search", None),
            ],
            regions: vec![],
            page_type: InterfaceType::SearchResults,
            state: PageState::default(),
            text_excerpt: "Shop".into(),
            document_text_length: 4,
            screenshot_path: None,
            screenshot_digest: None,
            content_hash: "h".into(),
            source_channels: vec![],
            accessibility_summary: vec![],
            auth_form: None,
        });
        w
    }

    #[test]
    fn prose_plan_becomes_a_goal_analysis() {
        let text = "Here is the best way to compare monitors:\n1. Open the shop search page\n2. Search for monitors under $300\n3. Compare the first three results\n- Check USB-C on each one";
        let analysis = parse_goal_analysis(text).unwrap();
        assert!(
            analysis.task_spec.objective.contains("best way"),
            "{}",
            analysis.task_spec.objective
        );
        assert_eq!(analysis.initial_plan.len(), 4);
        assert!(analysis.initial_plan[0].title.contains("Open the shop"));
    }

    #[test]
    fn prose_click_and_type_become_actions() {
        let w = world_with_elements();
        let click = parse_decision("Now click [e2] to run the search.", &w).unwrap();
        assert!(matches!(
            click.action,
            Some(ComputerAction::Click { ref ref_id, .. }) if ref_id == "e2"
        ));
        let typing = parse_decision("Type \"monitors\" into [e5] and press enter.", &w).unwrap();
        assert!(matches!(
            &typing.action,
            Some(ComputerAction::TypeText { ref_id, text, .. }) if ref_id == "e5" && text == "monitors"
        ));
        let searching = parse_decision("Search for wireless headphones", &w).unwrap();
        assert!(matches!(
            &searching.action,
            Some(ComputerAction::TypeText { ref_id, text, .. }) if ref_id == "e5" && text == "wireless headphones"
        ));
    }

    #[test]
    fn prose_double_click_and_hover_become_actions() {
        let w = world_with_elements();
        let dbl = parse_decision("Double-click [e2] to open the folder.", &w).unwrap();
        assert!(matches!(
            dbl.action,
            Some(ComputerAction::DoubleClick { ref ref_id, .. }) if ref_id == "e2"
        ));
        let hov = parse_decision("Hover over [e2] to reveal the menu.", &w).unwrap();
        assert!(matches!(
            hov.action,
            Some(ComputerAction::Hover { ref ref_id, .. }) if ref_id == "e2"
        ));
    }

    #[test]
    fn json_double_click_and_hover_parse() {
        let text = r#"{"action":{"tool":"double_click","ref":"e3"}}"#;
        match parse_decision(text, &world()).unwrap().action.unwrap() {
            ComputerAction::DoubleClick { tab_id, ref_id } => {
                assert_eq!(tab_id, "tab1");
                assert_eq!(ref_id, "e3");
            }
            other => panic!("unexpected action: {other:?}"),
        }
        let text = r#"{"action":{"tool":"hover","ref":"e4"}}"#;
        match parse_decision(text, &world()).unwrap().action.unwrap() {
            ComputerAction::Hover { tab_id, ref_id } => {
                assert_eq!(tab_id, "tab1");
                assert_eq!(ref_id, "e4");
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn prose_url_codeblock_and_finish_become_actions() {
        let w = world_with_elements();
        let open = parse_decision("Open https://shop.example/deals please", &w).unwrap();
        assert!(matches!(
            &open.action,
            Some(ComputerAction::OpenTab { url, .. }) if url == "https://shop.example/deals"
        ));
        let write = parse_decision(
            "Save it to notes.md:\n```markdown\n# Deals\n- Monitor A\n```",
            &w,
        )
        .unwrap();
        assert!(matches!(
            &write.action,
            Some(ComputerAction::WriteFile { path, content }) if path == "notes.md" && content.contains("Monitor A")
        ));
        let done = parse_decision("All done — the comparison is complete.", &w).unwrap();
        assert!(matches!(done.action, Some(ComputerAction::Finish { .. })));
    }

    #[test]
    fn extracts_fenced_json_with_prose_and_trailing_commas() {
        let text = "Sure, here is my decision:\n```json\n{\"purpose\": \"open\", \"action\": {\"tool\": \"click\", \"ref\": \"e1\",},}\n```\nThanks";
        let value = extract_json_object(text).unwrap();
        assert_eq!(value["purpose"], "open");
        let decision = parse_decision(text, &world()).unwrap();
        assert!(decision.action.is_some());
    }

    #[test]
    fn accepts_camel_case_and_top_level_tool_format() {
        let text = r#"{"stateAssessment":"on page","purpose":"Search","expectedOutcome":{"kind":"text_present","description":"results shown","evidenceKeywords":["results"]},"tool":"type","refId":"e3","text":"laptop","tabId":"tab1"}"#;
        let decision = parse_decision(text, &world()).unwrap();
        assert_eq!(decision.state_assessment, "on page");
        match decision.action.clone().unwrap() {
            ComputerAction::TypeText { tab_id, ref_id, text } => {
                assert_eq!(tab_id, "tab1");
                assert_eq!(ref_id, "e3");
                assert_eq!(text, "laptop");
            }
            other => panic!("unexpected action: {other:?}"),
        }
        let expected = decision.expected_outcome.unwrap();
        assert_eq!(expected.kind, OutcomeKind::TextPresent);
        assert_eq!(expected.evidence_keywords, vec!["results".to_string()]);
    }

    #[test]
    fn fills_active_tab_and_defaults_expected_outcome() {
        let text = r#"{"purpose":"Click search","action":{"tool":"click","ref":"[e4]"},"expected_outcome":{"kind":"dialog","description":"filters open"}}"#;
        let decision = parse_decision(text, &world()).unwrap();
        match decision.action.clone().unwrap() {
            ComputerAction::Click { tab_id, ref_id } => {
                assert_eq!(tab_id, "tab1");
                assert_eq!(ref_id, "e4");
            }
            other => panic!("unexpected action: {other:?}"),
        }
        let expected = decision.expected_outcome.unwrap();
        assert_eq!(expected.kind, OutcomeKind::DialogVisible);
    }

    #[test]
    fn edits_and_searches_accept_the_usual_names() {
        let text = r#"{"tool":"str_replace","file_path":"src/a.rs","old_string":"let a = 1;","new_string":""}"#;
        match parse_decision(text, &world()).unwrap().action.unwrap() {
            ComputerAction::EditFile { path, old_text, new_text } => {
                assert_eq!((path.as_str(), old_text.as_str(), new_text.as_str()), ("src/a.rs", "let a = 1;", ""));
            }
            other => panic!("unexpected action: {other:?}"),
        }
        let incomplete = r#"{"action":{"tool":"edit_file","path":"a.rs","old_text":"x"}}"#;
        assert!(parse_decision(incomplete, &world()).unwrap_err().contains("new_text"));
        let text = r#"{"action":{"tool":"grep","pattern":"fn main"}}"#;
        assert!(matches!(
            parse_decision(text, &world()).unwrap().action.unwrap(),
            ComputerAction::SearchFiles { query, path: None } if query == "fn main"
        ));
    }

    #[test]
    fn a_plain_answer_needs_no_task() {
        let analysis = parse_goal_analysis(r#"{"turn":"t-1","reply":"Hello! What shall we build?"}"#).unwrap();
        assert_eq!(analysis.reply.as_deref(), Some("Hello! What shall we build?"));
        let analysis = parse_goal_analysis(r#"{"objective":"x","reply":null}"#).unwrap();
        assert_eq!(analysis.reply, None);
    }

    #[test]
    fn unknown_tool_is_reported() {
        let err = parse_decision(r#"{"action":{"tool":"teleport","x":1}}"#, &world()).unwrap_err();
        assert!(err.contains("unknown tool"));
    }

    #[test]
    fn decision_without_action_or_updates_is_rejected() {
        let err = parse_decision(r#"{"purpose":"thinking"}"#, &world()).unwrap_err();
        assert!(err.contains("neither an action"));
    }

    #[test]
    fn goal_analysis_gets_ids_and_defaults() {
        let text = r#"{
          "task_spec": {
            "objective": "Compare monitors",
            "requirements": ["Find three monitors under $300"],
            "constraints": [{"description": "Budget $300"}],
            "deliverables": [{"description": "Comparison", "kind": "comparison"}],
            "unknowns": ["Warranty terms"],
            "assumptions": [{"statement": "Prices are USD"}],
            "completion_criteria": ["Three candidates compared with sources"]
          },
          "initial_plan": ["Research", {"title": "Compare", "depends_on": ["step-1"]}],
          "clarificationQuestions": []
        }"#;
        let analysis = parse_goal_analysis(text).unwrap();
        assert_eq!(analysis.task_spec.objective, "Compare monitors");
        assert!(!analysis.task_spec.explicit_requirements.is_empty());
        assert!(analysis.task_spec.explicit_requirements[0].id.starts_with("r-"));
        assert!(analysis.task_spec.assumptions[0].created_at.timestamp() > 0);
        assert_eq!(analysis.initial_plan.len(), 2);
        assert!(!analysis.needs_clarification);
    }

    #[test]
    fn requirement_updates_object_map_is_accepted() {
        let text = r#"{"requirement_updates":{"r-1":true},"facts":["Monitor A costs $250"]}"#;
        let decision = parse_decision(text, &world()).unwrap();
        assert_eq!(decision.requirement_updates[0].id, "r-1");
        assert_eq!(decision.facts[0].statement, "Monitor A costs $250");
    }

    #[test]
    fn percentages_are_clamped() {
        let text = r#"{"confidence":85,"uncertainty":-1,"facts":["x"]}"#;
        let decision = parse_decision(text, &world()).unwrap();
        assert!((decision.confidence - 0.85).abs() < 0.001);
        assert_eq!(decision.uncertainty, 0.0);
    }
}
