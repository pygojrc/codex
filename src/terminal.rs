//! Start the official embedded Dot view without dispatching Codex CLI subcommands.
use anyhow::{Context, Result, ensure};
use clap::Parser;
use codex_login::{auth::login_with_chatgpt_auth_tokens, token_data::parse_chatgpt_jwt_claims};
use codex_tui::{Cli, ExitReason};

pub async fn run(target: Option<String>) -> Result<()> {
    if let Some(token) = std::env::var_os("DOT_ACCESS_TOKEN") {
        let token = token.to_str().context("Invalid DOT_ACCESS_TOKEN")?.trim();
        if !token.is_empty() {
            let claims = parse_chatgpt_jwt_claims(token)
                .map_err(|_| anyhow::anyhow!("Invalid DOT_ACCESS_TOKEN"))?;
            let account = claims
                .chatgpt_account_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .context("Missing ChatGPT account ID")?;
            ensure!(
                claims
                    .chatgpt_user_id
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()),
                "Missing ChatGPT user ID"
            );
            let home = codex_utils_home_dir::find_codex_home()?;
            login_with_chatgpt_auth_tokens(home.as_path(), token, account, None)?;
        }
    }
    let mut cli = Cli::try_parse_from(["dot"])?;
    cli.agents_overview = true;
    cli.config_overrides.raw_overrides.extend([
        "features.tui_dots=true".into(),
        "check_for_update_on_startup=false".into(),
        "suppress_unstable_features_warning=true".into(),
        "model_provider=\"openai\"".into(),
    ]);
    codex_tui::set_dot_target(target);
    let exit = Box::pin(codex_tui::run_main(
        cli,
        codex_arg0::Arg0DispatchPaths {
            codex_self_exe: Some(std::env::current_exe()?),
            ..Default::default()
        },
        codex_config::LoaderOverrides::default(),
        None,
    ))
    .await?;
    if let ExitReason::Fatal(message) = exit.exit_reason {
        anyhow::bail!("{message}");
    }
    Ok(())
}
