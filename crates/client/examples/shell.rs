//! Prints the projects and threads of a running server, then exits.
//!
//! ```sh
//! TERN_SERVER=ws://127.0.0.1:3773 TERN_TOKEN=... cargo run -p tern-client --example shell
//! ```

use std::process::ExitCode;

use tern_client::{Connection, Endpoint, Shell};
use tern_protocol::shell::{SUBSCRIBE_SHELL, ShellStreamItem, SubscribeShellInput};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let (Ok(origin), Ok(bearer_token)) =
        (std::env::var("TERN_SERVER"), std::env::var("TERN_TOKEN"))
    else {
        eprintln!("set TERN_SERVER (such as ws://127.0.0.1:3773) and TERN_TOKEN");
        return ExitCode::from(2);
    };

    match print_shell(&Endpoint {
        origin,
        bearer_token,
    })
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn print_shell(endpoint: &Endpoint) -> Result<(), Box<dyn std::error::Error>> {
    let connection = Connection::connect(endpoint).await?;
    let input = SubscribeShellInput {
        request_completion_marker: Some(true),
        ..Default::default()
    };
    let mut items = connection.subscribe::<ShellStreamItem>(SUBSCRIBE_SHELL, input)?;

    let mut shell = Shell::default();
    while !shell.synchronized {
        let Some(item) = items.next().await else {
            return Err("the shell stream ended before it synchronized".into());
        };
        shell.apply(item?);
    }

    println!(
        "sequence {}: {} projects, {} threads",
        shell.sequence,
        shell.projects.len(),
        shell.threads.len(),
    );
    for project in &shell.projects {
        println!("{} ({})", project.title, project.workspace_root);
        for thread in shell
            .threads
            .iter()
            .filter(|thread| thread.project_id == project.id)
        {
            let waiting = if thread.pending_runtime_request.is_some() {
                " [needs you]"
            } else {
                ""
            };
            println!("  {:?} {}{waiting}", thread.status, thread.title);
        }
    }
    Ok(())
}
