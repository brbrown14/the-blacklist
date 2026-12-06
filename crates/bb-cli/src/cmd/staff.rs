//! `bb-cli staff …`: staff accounts (the first admin has to be created here,
//! before anyone can sign in to the console).

use bb_core::enums::StaffRole;
use bb_db::repo::{audit, staff};
use clap::Subcommand;
use serde_json::json;

use super::Ctx;

/// `staff` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Create a staff user bound to an identity-provider subject.
    Add {
        /// The OIDC `sub` claim of the account (for Authelia: the user name).
        #[arg(long)]
        oidc_sub: String,
        /// E-mail address.
        #[arg(long)]
        email: Option<String>,
        /// Display name.
        #[arg(long)]
        name: Option<String>,
        /// `admin`, `reviewer`, …
        #[arg(long, default_value = "reviewer")]
        role: String,
    },
    /// List staff users.
    List,
}

/// Runs a `staff` command.
pub async fn run(cmd: Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    match cmd {
        Cmd::Add {
            oidc_sub,
            email,
            name,
            role,
        } => {
            let role: StaffRole = role.parse()?;
            // `bb_worker` may not write `staff_user`; the owner role may.
            let owner = ctx.owner_pool().await?;
            let mut owner_conn = bb_db::acquire(&owner).await?;
            let user = staff::insert(
                &mut owner_conn,
                &staff::NewStaff {
                    oidc_sub,
                    email,
                    display_name: name,
                    role,
                },
            )
            .await?;
            audit::append(
                &mut conn,
                &audit::AuditEntry::new(audit::actor::system("cli"), "staff.create")
                    .target("staff_user", user.id)
                    .payload(json!({ "role": role.as_str() })),
            )
            .await?;
            println!("staff user {} created with role {role}", user.id);
        }
        Cmd::List => {
            for u in staff::list(&mut conn).await? {
                println!("{u:?}");
            }
        }
    }
    Ok(())
}
