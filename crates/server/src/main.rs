use std::process::ExitCode;

use clap::Parser;
use loreforge_server::cli::{Cli, Command};
use loreforge_server::config::Config;
use loreforge_server::{commands, openapi, telemetry};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let command = cli.command.unwrap_or(Command::Serve);

    if matches!(command, Command::Openapi) {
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
    if matches!(command, Command::KindsMeta) {
        return match serde_json::to_string_pretty(&loreforge_domain::kinds::meta()) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("failed to serialize the kinds metadata: {err}");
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

    if matches!(command, Command::Healthcheck) {
        return if commands::healthcheck(&config).await {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    telemetry::init(
        config.log_format,
        &config.log_filter,
        !matches!(command, Command::Serve | Command::Migrate),
    );

    // Account commands talk to a person at a terminal: errors go to stderr as plain text.
    #[cfg(feature = "dev-tools")]
    let interactive = matches!(
        command,
        Command::CreateUser(_)
            | Command::ResetPassword(_)
            | Command::Reindex
            | Command::Backup(_)
            | Command::Restore(_)
            | Command::SeedDemo(_)
    );
    #[cfg(not(feature = "dev-tools"))]
    let interactive = matches!(
        command,
        Command::CreateUser(_)
            | Command::ResetPassword(_)
            | Command::Reindex
            | Command::Backup(_)
            | Command::Restore(_)
    );
    let result = match command {
        Command::Serve => commands::serve(config).await,
        Command::Migrate => commands::migrate(config).await,
        Command::CreateUser(args) => commands::create_user(config, args).await,
        Command::ResetPassword(args) => commands::reset_password(config, args).await,
        Command::Reindex => commands::reindex(config).await,
        Command::Backup(args) => commands::backup(config, args).await,
        Command::Restore(args) => commands::restore(config, args).await,
        #[cfg(feature = "dev-tools")]
        Command::SeedDemo(args) => loreforge_server::seed::seed_demo(config, args).await,
        Command::Healthcheck | Command::Openapi | Command::KindsMeta => unreachable!("handled above"),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if interactive => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
        Err(err) => {
            tracing::error!(error = %err, "fatal error");
            ExitCode::FAILURE
        }
    }
}
