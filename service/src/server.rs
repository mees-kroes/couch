//! Puts everything together, runs it, and stops it tidily.
use std::{
    fs::{self, DirBuilder, Permissions},
    net::SocketAddr,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
    sync::Arc,
    time::Duration,
};

use tokio::{
    net::{TcpListener, TcpSocket},
    signal::unix::{SignalKind, signal},
};

use crate::{
    admin::HOUSEHOLDS,
    ahead::LookAhead,
    config::Config,
    diary::{self, Diary},
    error::{StoreError, StoreResult},
    images::Images,
    keep::Keep,
    library::Library,
    log::note,
    pages::Pages,
    playback::Playback,
    pulse,
    refresh::Refresher,
    store::Store,
    web::{self, App},
};

pub const CACHE_FILE: &str = "couch.db";
pub const KEEP_FILE: &str = "keep.db";
pub use crate::diary::DIARY_FILE;
/// Requests that still run get this long.
const GOODBYE: Duration = Duration::from_secs(5);
/// Linux takes twice as much. Without a number it lets one connection grow to four megabytes.
const SEND_BUFFER_BYTES: u32 = 64 * 1024;
/// Connections that wait until we pick up.
const WAITING_MAX: u32 = 1024;

/// Only for this user: there are tokens, passwords and histories in here.
pub fn state_dir(path: &Path) -> StoreResult<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    Ok(fs::set_permissions(path, Permissions::from_mode(0o700))?)
}

/// What answers, and what keeps the copies fresh.
pub struct Service {
    pub app: Arc<App>,
    pub refresher: Arc<Refresher>,
    pub ahead: Arc<LookAhead>,
    pub diary: Arc<Diary>,
}

/// Everything but the listening. Also what the tests use.
pub fn build(config: &Config) -> StoreResult<Service> {
    config
        .check_hosts_and_proxy()
        .map_err(|error| StoreError::Io(std::io::Error::other(error.to_string())))?;
    config
        .check_cors_origins()
        .map_err(|error| StoreError::Io(std::io::Error::other(error.to_string())))?;
    state_dir(&config.state_dir)?;
    let keep = Arc::new(Keep::open(&config.state_dir.join(KEEP_FILE))?);
    let store = Store::open(&config.state_dir.join(CACHE_FILE))?;
    let labels: Vec<&str> = config
        .households
        .iter()
        .map(|household| household.label.as_str())
        .collect();
    store.save_fact(HOUSEHOLDS, &labels.join(","))?;
    store.forget_other_households(&labels)?;
    keep.forget_other_sessions(&labels)?;
    keep.forget_other_disliked_households(&labels)?;
    keep.forget_other_seen_elsewhere_households(&labels)?;
    let diary = Arc::new(Diary::open(&config.state_dir, config.diary_enabled));
    keep.attach_diary(Arc::clone(&diary));
    keep.expire_inactive_devices()?;
    register_diary_secrets(&diary, config, &keep);
    diary.forget_other_households(&labels);
    let images = Arc::new(Images::new(config)?);
    images.attach_diary(Arc::clone(&diary));
    let library = Arc::new(Library::new(config, store, Arc::clone(&keep)));
    library.aio.attach_diary(Arc::clone(&diary));
    library.tmdb.attach_diary(Arc::clone(&diary));
    library.ratings.attach_diary(Arc::clone(&diary));
    library.intros.attach_diary(Arc::clone(&diary));
    library.direct_words.attach_diary(Arc::clone(&diary));
    library.tv_guides.attach_diary(Arc::clone(&diary));
    let refresher = Arc::new(Refresher::new(
        library,
        Arc::clone(&images),
        &config.language,
    ));
    let pages = Pages::new(Arc::clone(&refresher));
    let playback = Arc::new(Playback::new(Arc::clone(&refresher), config));
    playback.attach_diary(Arc::clone(&diary));
    let ahead = Arc::new(LookAhead::new(
        Arc::clone(&refresher),
        Arc::clone(&playback),
        config,
    ));
    let app =
        App::new(config, pages, playback, keep, images, Arc::clone(&diary)).ok_or_else(|| {
            StoreError::Io(std::io::Error::other(
                "COUCH_CLIENT_IP_HEADER is no name of a header",
            ))
        })?;
    Ok(Service {
        app: Arc::new(app),
        refresher,
        ahead,
        diary,
    })
}

fn register_diary_secrets(diary: &Diary, config: &Config, keep: &Keep) {
    diary.register_secret(config.tmdb_token.expose());
    for household in &config.households {
        diary.register_secret(household.user.expose());
        if let Some(password) = &household.password {
            diary.register_secret(password.expose());
        }
        if let Ok(Some(password)) = keep.password(&household.label) {
            diary.register_secret(password.expose());
        }
    }
}

pub fn run(config: &Config, has_trailers: bool) -> StoreResult<()> {
    let Service {
        app,
        refresher,
        ahead,
        diary,
    } = build(config)?;
    diary::install_panic_hook(&diary);
    refresher.library.show_trailers(has_trailers);
    if config.client_ip_header.is_none() {
        note("COUCH_CLIENT_IP_HEADER is not set: behind a proxy, all clients share one limit");
    }
    let keeper = {
        let refresher = Arc::clone(&refresher);
        std::thread::Builder::new()
            .name("couch-keeper".to_owned())
            .spawn(move || refresher.run())?
    };
    let ahead_thread = if ahead.is_enabled() {
        let ahead = Arc::clone(&ahead);
        Some(
            std::thread::Builder::new()
                .name("couch-ahead".to_owned())
                .spawn(move || ahead.run())?,
        )
    } else {
        None
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(64)
        .enable_all()
        .build()?;
    let served = runtime.block_on(serve(config, app));
    runtime.shutdown_timeout(GOODBYE);
    refresher.stop();
    keeper.thread().unpark();
    ahead.stop();
    if let Some(thread) = ahead_thread {
        thread.thread().unpark();
    }
    diary::clear_panic_hook();
    diary.stop();
    // The keeper and look-ahead may be waiting on upstream. They hold nothing that must finish.
    served
}

/// What the system keeps for somebody who does not read his answer is small.
fn listen(address: SocketAddr) -> std::io::Result<TcpListener> {
    let socket = match address {
        SocketAddr::V4(_) => TcpSocket::new_v4()?,
        SocketAddr::V6(_) => TcpSocket::new_v6()?,
    };
    socket.set_reuseaddr(true)?;
    // Every connection gets this from the one that listens.
    socket.set_send_buffer_size(SEND_BUFFER_BYTES)?;
    socket.bind(address)?;
    socket.listen(WAITING_MAX)
}

async fn serve(config: &Config, app: Arc<App>) -> StoreResult<()> {
    let listener = listen(config.listen)?;
    let address = listener.local_addr()?;
    note(&format!("listening on http://{address}"));
    std::thread::Builder::new()
        .name("couch-pulse".to_owned())
        .spawn(move || pulse::watch(address))?;
    let service = web::router(app).into_make_service_with_connect_info::<web::Line>();
    let mut terminated = signal(SignalKind::terminate())?;
    let (stopped, mut is_stopped) = tokio::sync::watch::channel(false);
    let asked = async move {
        tokio::select! {
            _ = terminated.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        stopped.send(true).ok();
    };
    let serving = std::future::IntoFuture::into_future(
        axum::serve(listener, service).with_graceful_shutdown(asked),
    );
    let late = async {
        // Counts from when someone asked to stop, not from the start.
        is_stopped.wait_for(|stopped| *stopped).await.ok();
        tokio::time::sleep(GOODBYE).await;
    };
    tokio::select! {
        served = serving => served?,
        () = late => note("some requests were cut off"),
    }
    Ok(())
}
