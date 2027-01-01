//! Canal local por el que el navegador entrega descargas.

use std::sync::Arc;
use std::time::Duration;

use rafaga_core::{AddRequest, Expectation, RequestHeaders};
use rafaga_host::protocol::{self, Download, Reply, Request};
use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

use crate::{window, App};

const PROBE_TIMEOUT: Duration = Duration::from_secs(12);

pub async fn listen(handle: AppHandle, app: Arc<App>) {
    let name = rafaga_host::pipe_name();
    // Ser la primera instancia impide que otro programa suplante el canal.
    let mut server = match ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&name)
    {
        Ok(server) => server,
        Err(error) => {
            tracing::error!(%error, "sin canal para el navegador");
            return;
        }
    };
    loop {
        if let Err(error) = server.connect().await {
            tracing::warn!(%error, "conexión fallida en el canal");
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        }
        let next = match ServerOptions::new()
            .reject_remote_clients(true)
            .create(&name)
        {
            Ok(next) => next,
            Err(error) => {
                tracing::error!(%error, "se perdió el canal del navegador");
                return;
            }
        };
        let client = std::mem::replace(&mut server, next);
        let (handle, app) = (handle.clone(), app.clone());
        tauri::async_runtime::spawn(async move {
            if let Err(error) = serve(client, &handle, &app).await {
                tracing::debug!(%error, "cliente del canal desconectado");
            }
        });
    }
}

async fn serve(client: NamedPipeServer, handle: &AppHandle, app: &App) -> std::io::Result<()> {
    let mut reader = BufReader::new(client);
    let mut line = Vec::new();
    (&mut reader)
        .take(protocol::MAX_MESSAGE as u64 + 2)
        .read_until(b'\n', &mut line)
        .await?;
    // Se valida otra vez: cualquier programa del usuario puede escribir aquí.
    let reply = match protocol::parse(&line) {
        Ok(Request::Ping) => Reply::ok(),
        Ok(Request::Download(download)) => match accept(app, *download).await {
            Ok(()) => {
                if app.prefs().show_on_browser_download {
                    window::show(handle);
                }
                Reply::ok()
            }
            Err(error) => Reply::error(error),
        },
        Err(error) => Reply::error(error),
    };
    let mut answer = serde_json::to_vec(&reply)?;
    answer.push(b'\n');
    let client = reader.get_mut();
    client.write_all(&answer).await?;
    client.flush().await?;
    // Esperar a que el puente cierre: desconectar antes perdería la respuesta.
    let _ = tokio::time::timeout(Duration::from_secs(5), client.read_u8()).await;
    Ok(())
}

/// Comprueba que la aplicación obtiene lo mismo que el navegador antes de
/// aceptar. Si no (sesión, formulario POST…), el navegador sigue con ella.
async fn accept(app: &App, download: Download) -> rafaga_core::Result<()> {
    let optional = [
        ("cookie", download.cookies),
        ("referer", download.referrer),
        ("user-agent", download.user_agent),
    ];
    let headers =
        RequestHeaders::new(optional.into_iter().filter_map(|(name, value)| {
            Some((name.to_string(), value.filter(|v| !v.is_empty())?))
        }));
    let expected = Expectation {
        size: download.total_bytes.filter(|&size| size > 0),
        content_type: download.mime,
    };
    let probe = app.manager.probe(&download.url, &headers);
    let info = tokio::time::timeout(PROBE_TIMEOUT, probe)
        .await
        .map_err(|_| rafaga_core::Error::Network("se agotó el tiempo de espera".into()))??;
    if !expected.accepts(&info) {
        return Err(rafaga_core::Error::Unexpected);
    }
    app.manager.add(AddRequest {
        url: download.url,
        headers,
        dir: None,
        file_name: download.file_name.filter(|n| !n.is_empty()),
        group: None,
    })?;
    Ok(())
}
