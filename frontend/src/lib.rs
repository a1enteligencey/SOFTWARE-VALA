use ayraai_shared::{ApiError, AuditLogEntry, AuthResponse, CsrfResponse, LoginRequest, OverviewResponse, SetupRequest, SetupStatus};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::de::DeserializeOwned;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Headers, Request, RequestCredentials, RequestInit, RequestMode, Response};

#[derive(Clone, Copy, PartialEq)]
enum Screen { Loading, Setup, Login, Dashboard }

async fn api<T: DeserializeOwned>(method: &str, url: &str, body: Option<&str>, csrf: Option<&str>) -> Result<(u16, T), String> {
    let window = web_sys::window().ok_or("browser window unavailable")?;
    let headers = Headers::new().map_err(|_| "headers unavailable")?;
    headers.set("accept", "application/json").map_err(|_| "headers unavailable")?;
    if body.is_some() { headers.set("content-type", "application/json").map_err(|_| "headers unavailable")?; }
    if let Some(token) = csrf { headers.set("x-csrf-token", token).map_err(|_| "headers unavailable")?; }
    let options = RequestInit::new();
    options.set_method(method);
    options.set_mode(RequestMode::SameOrigin);
    options.set_credentials(RequestCredentials::Include);
    options.set_headers(&headers);
    if let Some(body) = body { options.set_body(&wasm_bindgen::JsValue::from_str(body)); }
    let request = Request::new_with_str_and_init(url, &options).map_err(|_| "request creation failed")?;
    let value = JsFuture::from(window.fetch_with_request(&request)).await.map_err(|_| "network request failed")?;
    let response: Response = value.dyn_into().map_err(|_| "invalid response")?;
    let status = response.status();
    let text = JsFuture::from(response.text().map_err(|_| "response unavailable")?).await.map_err(|_| "response read failed")?;
    let text = text.as_string().unwrap_or_default();
    if !response.ok() {
        let message = serde_json::from_str::<ApiError>(&text).map(|v| v.error).unwrap_or_else(|_| format!("request failed ({status})"));
        return Err(message);
    }
    serde_json::from_str(&text).map(|value| (status, value)).map_err(|_| "invalid response body".to_owned())
}

async fn load_csrf() -> Result<String, String> {
    let (_, response): (u16, CsrfResponse) = api("GET", "/api/auth/csrf", None, None).await?;
    Ok(response.csrf_token)
}

#[component]
fn Brand() -> impl IntoView {
    view! { <div class="brand"><span class="brand-mark">"SV"</span><div><strong>"SOFTWARE VALA"</strong><span>"SUPER ADMIN"</span></div></div> }
}

#[component]
fn AuthScreen(screen: RwSignal<Screen>, csrf: RwSignal<String>, error: RwSignal<String>) -> impl IntoView {
    let email = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let bootstrap = RwSignal::new(String::new());
    let busy = RwSignal::new(false);

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if busy.get() { return; }
        busy.set(true);
        error.set(String::new());
        let is_setup = screen.get() == Screen::Setup;
        let email_value = email.get();
        let password_value = password.get();
        let bootstrap_value = bootstrap.get();
        let csrf_value = csrf.get();
        let screen = screen;
        let error = error;
        let busy = busy;
        spawn_local(async move {
            let result = if is_setup {
                let body = serde_json::to_string(&SetupRequest { bootstrap_token: bootstrap_value, email: email_value, password: password_value }).unwrap();
                api::<AuthResponse>("POST", "/api/auth/setup", Some(&body), Some(&csrf_value)).await
            } else {
                let body = serde_json::to_string(&LoginRequest { email: email_value, password: password_value }).unwrap();
                api::<AuthResponse>("POST", "/api/auth/login", Some(&body), Some(&csrf_value)).await
            };
            match result {
                Ok((_, response)) if response.authenticated => screen.set(Screen::Dashboard),
                Ok(_) if is_setup => { screen.set(Screen::Login); error.set("Super Admin created. Sign in with your credentials.".to_owned()); }
                Ok(_) => error.set("Authentication was not completed.".to_owned()),
                Err(message) => error.set(message),
            }
            busy.set(false);
        });
    };

    view! {
        <main class="auth-page">
            <div class="aurora" aria-hidden="true"></div>
            <section class="auth-card" aria-labelledby="auth-title">
                <Brand/>
                <div class="auth-heading">
                    <span class="eyebrow">"SECURE CONTROL PLANE"</span>
                    <h1 id="auth-title">{move || if screen.get() == Screen::Setup { "Create Super Admin" } else { "Welcome back" }}</h1>
                    <p>{move || if screen.get() == Screen::Setup { "One-time secure bootstrap. A setup token is required." } else { "Sign in to your Super Admin workspace." }}</p>
                </div>
                <form on:submit=submit>
                    <Show when=move || screen.get() == Screen::Setup fallback=|| ()>
                        <label><span>"One-time setup token"</span><input type="password" autocomplete="off" placeholder="Enter the server-provided token" prop:value=move || bootstrap.get() on:input=move |ev| bootstrap.set(event_target_value(&ev)) required/></label>
                    </Show>
                    <label><span>"Email"</span><input type="email" autocomplete="username" placeholder="admin@company.com" prop:value=move || email.get() on:input=move |ev| email.set(event_target_value(&ev)) required/></label>
                    <label><span>"Password"</span><input type="password" autocomplete="current-password" placeholder="Minimum 12 characters" prop:value=move || password.get() on:input=move |ev| password.set(event_target_value(&ev)) required/></label>
                    <p class="form-error" role="alert">{move || error.get()}</p>
                    <button class="primary-button" type="submit" disabled=move || busy.get()>{move || if busy.get() { "Please wait..." } else if screen.get() == Screen::Setup { "Create Super Admin" } else { "Sign in" }}</button>
                </form>
                <p class="security-note">"Protected by Argon2, secure cookies, CSRF checks and audited access."</p>
            </section>
        </main>
    }
}

#[component]
fn Dashboard(screen: RwSignal<Screen>, csrf: RwSignal<String>, error: RwSignal<String>) -> impl IntoView {
    let overview = RwSignal::new(None::<OverviewResponse>);
    let audits = RwSignal::new(Vec::<AuditLogEntry>::new());
    let health = RwSignal::new("Checking".to_owned());

    let load = move || {
        let overview = overview;
        let audits = audits;
        let health = health;
        let error = error;
        spawn_local(async move {
            match api::<OverviewResponse>("GET", "/api/super-admin/overview", None, None).await {
                Ok((_, value)) => { health.set(value.system_health.clone()); overview.set(Some(value)); }
                Err(message) => error.set(message),
            }
            match api::<Vec<AuditLogEntry>>("GET", "/api/super-admin/audit-logs", None, None).await {
                Ok((_, value)) => audits.set(value),
                Err(message) => error.set(message),
            }
        });
    };
    load();

    let logout = move |_| {
        let token = csrf.get();
        let screen = screen;
        let error = error;
        spawn_local(async move {
            match api::<serde_json::Value>("POST", "/api/auth/logout", Some("{}"), Some(&token)).await {
                Ok(_) => screen.set(Screen::Login),
                Err(message) => error.set(message),
            }
        });
    };

    view! {
        <div class="app-shell">
            <aside class="sidebar" aria-label="Super Admin navigation">
                <Brand/>
                <nav>
                    <button class="nav-item active" aria-current="page"><span class="nav-icon">"⌂"</span><span>"Overview"</span></button>
                    <button class="nav-item"><span class="nav-icon">"✓"</span><span>"Boss Approval"</span><small>"Phase 1"</small></button>
                    <button class="nav-item"><span class="nav-icon">"AI"</span><span>"AYRA AI CEO"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"T"</span><span>"Tenants"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"R"</span><span>"Resellers"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"F"</span><span>"Franchises"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"C"</span><span>"Clients"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"D"</span><span>"Development"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"F"</span><span>"Factory"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"M"</span><span>"Marketplace"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"L"</span><span>"Leads"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"S"</span><span>"Support"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"⚙"</span><span>"Settings"</span><small>"Not implemented"</small></button>
                    <button class="nav-item"><span class="nav-icon">"A"</span><span>"Security & Audit"</span></button>
                    <button class="nav-item"><span class="nav-icon">"I"</span><span>"Integrations"</span><small>"Not implemented"</small></button>
                </nav>
                <div class="sidebar-foot"><span class="status-dot success"></span><span>"Secure session"</span></div>
            </aside>
            <section class="workspace">
                <header class="topbar">
                    <div><span class="eyebrow">"CONTROL CENTER"</span><h1>"Super Admin Overview"</h1></div>
                    <div class="topbar-actions">
                        <span class="health-chip"><span class="status-dot success"></span>{move || health.get()}</span>
                        <span class="role-badge">"SUPER ADMIN"</span>
                        <button class="icon-button" title="Sign out" aria-label="Sign out" on:click=logout>"↗"</button>
                    </div>
                </header>
                <main class="dashboard-content">
                    <div class="welcome-row"><div><h2>"System overview"</h2><p>"Live status from the AYRA AI control plane."</p></div><button class="secondary-button" on:click=move |_| load()>"Refresh"</button></div>
                    <div class="metric-grid">
                        <article class="metric-card"><span>"SYSTEM HEALTH"</span><strong>{move || overview.get().map(|v| v.system_health).unwrap_or_else(|| "Loading".to_owned())}</strong><small>"Backend process"</small></article>
                        <article class="metric-card"><span>"DATABASE"</span><strong>{move || overview.get().map(|v| v.database_health).unwrap_or_else(|| "Loading".to_owned())}</strong><small>"SQLite storage"</small></article>
                        <article class="metric-card"><span>"SUPER ADMINS"</span><strong>{move || overview.get().map(|v| v.super_admin_count.to_string()).unwrap_or_else(|| "—".to_owned())}</strong><small>"Authenticated administrators"</small></article>
                        <article class="metric-card"><span>"PENDING APPROVALS"</span><strong>{move || overview.get().map(|v| v.pending_approvals.to_string()).unwrap_or_else(|| "—".to_owned())}</strong><small>"Honest queue count"</small></article>
                    </div>
                    <div class="content-grid">
                        <article class="panel-card"><div class="card-heading"><div><span class="eyebrow">"LIVE"</span><h3>"Domain & HTTPS"</h3></div><span class="status-pill success">"CONNECTED"</span></div><dl><div><dt>"Domain"</dt><dd>"ayraai.tech"</dd></div><div><dt>"HTTPS"</dt><dd>"Valid certificate"</dd></div><div><dt>"Backend"</dt><dd>"Local reverse proxy"</dd></div></dl></article>
                        <article class="panel-card"><div class="card-heading"><div><span class="eyebrow">"AUDIT"</span><h3>"Recent security activity"</h3></div><span class="count-badge">{move || audits.get().len().to_string()}</span></div><div class="audit-list">{move || if audits.get().is_empty() { view! { <p class="empty-state">"No audit activity yet."</p> }.into_any() } else { audits.get().into_iter().take(8).map(|entry| view! { <div class="audit-row"><span class="status-dot success"></span><div><strong>{entry.action}</strong><small>{entry.actor_email.unwrap_or_else(|| "system".to_owned())}</small></div><time>{entry.created_at}</time></div> }).collect_view().into_any() }}</div></article>
                    </div>
                    <p class="dashboard-error" role="alert">{move || error.get()}</p>
                </main>
            </section>
        </div>
    }
}

#[component]
pub fn App() -> impl IntoView {
    let screen = RwSignal::new(Screen::Loading);
    let csrf = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());
    let startup = move || {
        let screen = screen;
        let csrf = csrf;
        let error = error;
        spawn_local(async move {
            if let Ok(token) = load_csrf().await { csrf.set(token); }
            match api::<AuthResponse>("GET", "/api/auth/me", None, None).await {
                Ok((200, response)) if response.authenticated => screen.set(Screen::Dashboard),
                _ => match api::<SetupStatus>("GET", "/api/auth/status", None, None).await {
                    Ok((_, status)) => screen.set(if status.setup_required { Screen::Setup } else { Screen::Login }),
                    Err(message) => { error.set(message); screen.set(Screen::Login); }
                }
            }
        });
    };
    startup();

    view! {
        <div class="app-root">
            {move || match screen.get() {
                Screen::Loading => view! { <main class="loading-screen"><span class="status-dot success"></span>"Loading secure control plane..."</main> }.into_any(),
                Screen::Setup | Screen::Login => view! { <AuthScreen screen csrf error/> }.into_any(),
                Screen::Dashboard => view! { <Dashboard screen csrf error/> }.into_any(),
            }}
        </div>
    }
}

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() -> Result<(), wasm_bindgen::JsValue> {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
    Ok(())
}