//! Send Senzing's default log output to a file: truncate on open, or append.
//!
//! Native opens and writes the file; the output can change at any time, from any thread.

use sz_rust_sdk::helpers::ExampleEnvironment;
use sz_rust_sdk::prelude::*;

fn main() -> SzResult<()> {
    let path = std::env::temp_dir().join("senzing-default-output.log");
    let logging = run(&path, SzLogOutput::file(&path), "truncate")?;
    let after_first = line_count(&path);
    println!("truncate: {} has {after_first} lines", path.display());

    // Append keeps the previous run's lines (SZ_LOG_OUTPUT_FILE_APPEND).
    drop(logging);
    run(&path, SzLogOutput::append_file(&path), "append")?;
    let after_second = line_count(&path);
    println!("append: {} has {after_second} lines", path.display());
    if after_second <= after_first {
        return Err(SzError::unknown(format!(
            "append lost the first run's lines ({after_first} then {after_second})"
        )));
    }
    Ok(())
}

/// Points the default output at `output`, runs the engine, then restores stderr (closing the file).
fn run(path: &std::path::Path, output: SzLogOutput, name: &str) -> SzResult<Box<dyn SzLogging>> {
    let env = ExampleEnvironment::initialize(&format!("logging-default-output-{name}"))?;
    let session =
        ExampleEnvironment::open_session(&env, &format!("logging-default-output-{name}"))?;
    let logging = env.get_logging()?;
    logging.set_default_output(output)?;
    logging.set_default_log_level(SzLogLevel::Debug)?;

    let engine = session.get_engine()?;
    engine.add_record("TEST", "FILE_1", r#"{"NAME_FULL": "Robert Smith"}"#, None)?;
    drop(engine);
    ExampleEnvironment::cleanup(env)?;

    logging.set_default_output(SzLogOutput::Stderr)?; // closes the file (destroy flushed it)
    logging.set_default_log_level(SzLogLevel::Error)?;
    println!("{name}: wrote to {}", path.display());
    Ok(logging)
}

fn line_count(path: &std::path::Path) -> usize {
    std::fs::read_to_string(path).map_or(0, |text| text.lines().count())
}
