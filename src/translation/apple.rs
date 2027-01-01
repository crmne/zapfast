//! A synchronous, worker-thread-only call into Apple's on-device translator.
use super::{Outcome, Target};
use std::ffi::{CStr, CString, c_char};

unsafe extern "C" {
    fn zapfast_translate(input: *const c_char) -> *mut c_char;
    fn zapfast_free_translation(output: *mut c_char);
}

fn call<T: serde::de::DeserializeOwned>(input: &[&str]) -> Option<T> {
    let json = CString::new(serde_json::to_vec(input).ok()?).ok()?;
    // SAFETY: the C string outlives the synchronous call. The bridge returns
    // either null or an owned strdup of the JSON, freed once below.
    let output = unsafe { zapfast_translate(json.as_ptr()) };
    if output.is_null() {
        return None;
    }
    // SAFETY: the slice only lives until deserialization into owned values.
    let result = serde_json::from_slice(unsafe { CStr::from_ptr(output) }.to_bytes()).ok();
    // SAFETY: this is the non-null allocation returned by the bridge.
    unsafe { zapfast_free_translation(output) };
    result
}

pub(super) fn targets() -> Option<Vec<Target>> {
    call(&["languages"])
}

pub(super) fn detect(sample: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Detected {
        language: String,
    }
    let results: Vec<Detected> = call(&["detect", sample])?;
    results.into_iter().next().map(|d| d.language)
}

pub(super) fn translate(from: Option<&str>, id: &str, texts: &[String]) -> Option<Vec<Outcome>> {
    let input: Vec<_> = ["translate", from.unwrap_or_default(), id]
        .into_iter()
        .chain(texts.iter().map(String::as_str))
        .collect();
    call(&input)
}
