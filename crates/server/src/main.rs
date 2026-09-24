use std::process::ExitCode;

use clap::Parser;
use loreforge_server::cli::{Cli, Command};
use loreforge_server::config::Config;
use loreforge_server::{commands, openapi, telemetry};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let command = cli.command.unwrap_or(Command::Serve);

    if let Command::Openapi = command {
        return match serde_json::to_string_pretty(&openapi::document()) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("failed to serialize the OpenAPI document: {err}");
                ExitCode::FAILURE
            }
        };
    }

    let config = match Config::from_env() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("configuration error: {err}");
            return ExitCode::from(2);
        }
    };

    if let Command::Healthcheck = command {
        return if commands::healthcheck(&config).await {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    telemetry::init(config.log_format, &config.log_filter);

    let result = match command {
        Command::Serve => commands::serve(config).await,
        Command::Migrate => commands::migrate(config).await,
        Command::Healthcheck | Command::Openapi => unreachable!("handled above"),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(error = %err, "fatal error");
            ExitCode::FAILURE
        }
    }
}
