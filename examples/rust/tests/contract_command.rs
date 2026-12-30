use open_contract_language_rust::run_interface_dataset;
use serde_json::Value;
use std::io::{self, Read};

#[path = "validator.rs"]
mod validator;
#[path = "../src/implementation.rs"]
mod implementation;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text)?;
    let request: Value = serde_json::from_str(&text)?;
    let report = run_interface_dataset(&request, |interface_id, input, _transform, _context| {
        match interface_id {
            "greet" => validator::validate_case(input, &Value::Null),
            _ => Err(format!("unknown interface ID: {interface_id}")),
        }
    }).map_err(io::Error::other)?;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
