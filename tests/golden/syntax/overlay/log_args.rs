//@ macros: logArgs=log::info,tracing::debug,warn
fn f() {
    log::info!(target: "db", "took {}ms", t.elapsed());
    tracing::debug!(?id, %name, user.id = u.id(), retries = %n, "sent {}", x.len());
    log::info!(a = 1, b:? = v.first(), c:%; "kv {}", w.unwrap());
    log::info!(b:debug = v, k:err; "x");
    warn!("literal key" = 1, 7 = 2, parent: &span, "msg");
    log::info!(logger => "ignoring {}", e.path());
    tracing::debug!(error.type = 1, http.request.method = %m);
    log::info!("{}", x == y, || a = b, f(|| c = d));
    warn!(a; b; c,);
}
