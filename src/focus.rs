//! Focused window from KWin. A small script inside KWin reports each focus
//! change over D-Bus, so nothing polls while a game runs.

use std::path::PathBuf;

use anyhow::{Context, bail};
use futures_util::StreamExt;
use tokio::sync::mpsc::UnboundedSender;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::names::BusName;
use zbus::{Connection, interface};

const NAME: &str = "org.noisetoggle.NoiseToggle";
const PATH: &str = "/org/noisetoggle/Focus";
const SCRIPT: &str = "noisetoggle-focus";
const KWIN: &str = "org.kde.KWin";

struct Reporter {
    focus: UnboundedSender<u32>,
}

#[interface(name = "org.noisetoggle.Focus")]
impl Reporter {
    async fn report(
        &self,
        pid: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) {
        // Only KWin knows the focus; ignore anyone else on the bus.
        let from_kwin = match (DBusProxy::new(connection).await, BusName::try_from(KWIN)) {
            (Ok(bus), Ok(name)) => bus.get_name_owner(name).await.ok().is_some_and(|owner| {
                header.sender().is_some_and(|sender| sender.as_str() == owner.as_str())
            }),
            _ => false,
        };
        if from_kwin && let Ok(pid) = pid.parse() {
            let _ = self.focus.send(pid);
        }
    }
}

/// Takes the program's bus name. `None` means another copy already runs.
pub async fn claim() -> anyhow::Result<Option<Connection>> {
    let connection = Connection::session().await.context("no desktop session bus")?;
    let flags = RequestNameFlags::DoNotQueue.into();
    match connection.request_name_with_flags(NAME, flags).await {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok(Some(connection)),
        Ok(_) | Err(zbus::Error::NameTaken) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Follows the focus for as long as the session lives, also over KWin restarts.
pub async fn run(connection: Connection, focus: UnboundedSender<u32>) -> anyhow::Result<()> {
    connection.object_server().at(PATH, Reporter { focus: focus.clone() }).await?;
    let bus = DBusProxy::new(&connection).await?;
    let mut owners = bus.receive_name_owner_changed_with_args(&[(0, KWIN)]).await?;
    if let Err(error) = install(&connection).await {
        eprintln!("focus: {error:#}. The wheel will use the loudest channel.");
    }
    while let Some(change) = owners.next().await {
        let _ = focus.send(0);
        if change.args()?.new_owner().is_some()
            && let Err(error) = install(&connection).await
        {
            eprintln!("focus: {error:#}");
        }
    }
    Ok(())
}

pub async fn uninstall(connection: &Connection) {
    let _ = scripting(connection, "unloadScript", &(SCRIPT,)).await;
}

async fn scripting<B>(connection: &Connection, method: &str, body: &B) -> zbus::Result<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    connection
        .call_method(Some(KWIN), "/Scripting", Some("org.kde.kwin.Scripting"), method, body)
        .await
}

async fn install(connection: &Connection) -> anyhow::Result<()> {
    let own = connection.unique_name().context("not on the bus")?.as_str();
    let script = format!(
        r#"function report(window) {{
    callDBus("{own}", "{PATH}", "org.noisetoggle.Focus", "Report", String(window ? window.pid : 0));
}}
workspace.windowActivated.connect(report);
report(workspace.activeWindow);
"#
    );
    let directory = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?)
        .join("noisetoggle");
    std::fs::create_dir_all(&directory)?;
    let file = directory.join("focus.js");
    std::fs::write(&file, script)?;

    // A copy left by a crash would report to a connection that is gone.
    scripting(connection, "unloadScript", &(SCRIPT,)).await.context("KWin is not available")?;
    let path = file.to_str().context("runtime directory is not UTF-8")?;
    let id: i32 = scripting(connection, "loadScript", &(path, SCRIPT)).await?.body().deserialize()?;
    if id < 0 {
        bail!("KWin refused the focus script");
    }
    connection
        .call_method(
            Some(KWIN),
            format!("/Scripting/Script{id}").as_str(),
            Some("org.kde.kwin.Script"),
            "run",
            &(),
        )
        .await?;
    Ok(())
}
