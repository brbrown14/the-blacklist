//! `bb-cli config …`: validate and print configuration; generate the web
//! wording file.

use bb_core::taxonomy::Wording;
use clap::Subcommand;

use super::Ctx;

const WORDING_TS_HEADER: &str = include_str!("wording_ts_header.txt");
const WORDING_TS_FOOTER: &str = include_str!("wording_ts_footer.txt");

/// `config` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Load and validate the configuration; print where it came from. Exits
    /// non-zero with every problem listed when it is invalid.
    Check {
        /// Also print the resolved tree (secrets masked).
        #[arg(long)]
        show: bool,
        /// Also apply the API-only rules (`[api]`, `[oidc]`, `[admin]`).
        #[arg(long)]
        api: bool,
    },
    /// Print the resolved configuration as JSON (secrets masked).
    Show,
    /// Print `web/src/shared/wording/generated.ts` from `config/wording.toml`.
    WordingTs,
}

/// Renders the TypeScript wording module.
pub fn wording_ts(wording: &Wording) -> anyhow::Result<String> {
    Ok(format!(
        "{WORDING_TS_HEADER}export const wording = {} as const;\n{WORDING_TS_FOOTER}",
        serde_json::to_string_pretty(wording)?
    ))
}

/// Runs a `config` command. `ctx` is `None` when loading failed; `Check`
/// reports that itself.
pub fn run(cmd: &Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    match cmd {
        Cmd::Check { show, api } => {
            if *api {
                ctx.cfg.validate_api()?;
            }
            println!("profile:      {}", ctx.cfg.profile.as_str());
            println!("config dir:   {}", ctx.source.dir.display());
            match &ctx.source.secrets_file {
                Some(p) => println!("secrets file: {}", p.display()),
                None => println!("secrets file: (none; secrets from BB_SECRETS__* or defaults)"),
            }
            // Also proves that wording.toml parses and covers every tier.
            let wording = Wording::load(&ctx.source.dir)?;
            println!("wording:      version {}", wording.wording_version);
            println!("review mode:  {}", ctx.cfg.review.mode);
            println!("configuration is valid");
            if *show {
                println!("{}", ctx.cfg.redacted_json()?);
            }
        }
        Cmd::Show => println!("{}", ctx.cfg.redacted_json()?),
        Cmd::WordingTs => {
            let wording = Wording::load(&ctx.source.dir)?;
            print!("{}", wording_ts(&wording)?);
        }
    }
    Ok(())
}
