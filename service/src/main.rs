use std::{path::PathBuf, process::ExitCode};

use couch::{
    admin,
    config::{Config, trailers_from_env},
    log::note,
    scene_maker, server,
};

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let outcome = match words.as_slice() {
        [] => match Config::from_env().and_then(|config| Ok((config, trailers_from_env()?))) {
            Ok((config, has_trailers)) => {
                server::run(&config, has_trailers).map_err(|error| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        },
        ["scenes", words @ ..] => scene_maker::run(words).map_err(|error| error.to_string()),
        ["admin", words @ ..] => {
            let state_dir = std::env::var_os("COUCH_STATE_DIR")
                .map_or_else(|| "/var/lib/couch".into(), PathBuf::from);
            admin::run(&state_dir, words, &mut std::io::stdout()).map_err(|error| error.to_string())
        }
        _ => Err(admin::USAGE.to_owned()),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            note(&error);
            ExitCode::FAILURE
        }
    }
}
