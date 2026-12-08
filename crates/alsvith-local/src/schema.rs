use std::error::Error;

use jsonschema::{PatternOptions, Retrieve, Uri, ValidationOptions};
use serde_json::Value;

pub(crate) fn validation_options() -> ValidationOptions<'static> {
    jsonschema::options()
        .with_retriever(Offline)
        .with_pattern_options(PatternOptions::regex().size_limit(256 * 1024))
}

struct Offline;

impl Retrieve for Offline {
    fn retrieve(&self, _: &Uri<String>) -> Result<Value, Box<dyn Error + Send + Sync>> {
        Err("schemas may only use references within the document".into())
    }
}
