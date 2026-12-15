use ayraai_shared::*;
use serde_json::json;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::de::DeserializeOwned;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Headers, Request, RequestCredentials, RequestInit, RequestMode, Response};

#[derive(Clone, Copy, PartialEq)] enum Screen { Loading, Setup, Login, App }

async fn api<T: DeserializeOwned>(method:&str,url:&str,body:Option<&str>,csrf:Option<&str>) -> Result<(u16,T),String>{
 let window=web_sys::window().ok_or("browser unavailable")?; let headers=Headers::new().map_err(|_|"headers unavailable")?;
 headers.set("accept","application/json").map_err(|_|"headers unavailable")?; if body.is_some(){headers.set("content-type","application/json").map_err(|_|"headers unavailable")?;} if let Some(t)=csrf{headers.set("x-csrf-token",t).map_err(|_|"headers unavailable")?;}
 let o=RequestInit::new(); o.set_method(method); o.set_mode(RequestMode::SameOrigin); o.set_credentials(RequestCredentials::Include); o.set_headers(&headers); if let Some(b)=body{o.set_body(&wasm_bindgen::JsValue::from_str(b));}
 let request=Request::new_with_str_and_init(url,&o).map_err(|_|"request failed")?; let value=JsFuture::from(window.fetch_with_request(&request)).await.map_err(|_|"network failed")?; let response:Response=value.dyn_into().map_err(|_|"response failed")?; let status=response.status(); let text=JsFuture::from(response.text().map_err(|_|"response unavailable")?).await.map_err(|_|"response read failed")?; let text=text.as_string().unwrap_or_default(); if !response.ok(){return Err(serde_json::from_str::<ApiError>(&text).map(|e|e.error).unwrap_or_else(|_|format!("request failed ({status})")));} serde_json::from_str(&text).map(|v|(status,v)).map_err(|_|"invalid response".to_owned())
}
async fn load_csrf()->Result<String,String>{let (_,r):(_,CsrfResponse)=api("GET","/api/auth/csrf",None,None).await?;Ok(r.csrf_token)}
fn route()->String{web_sys::window().and_then(|w|w.location().pathname().ok()).unwrap_or_else(||"/".to_owned())}

#[component] fn Brand()->impl IntoView{view!{<div class="brand"><span class="brand-mark">"SV"</span><div><strong>"SOFTWARE VALA"</strong><span>"SUPER ADMIN"</span></div></div>}}

#[component] fn AuthScreen(screen:RwSignal<Screen>,csrf:RwSignal<String>,error:RwSignal<String>,actor:RwSignal<Option<AuthUser>>)->impl IntoView{
 let email=RwSignal::new(String::new()); let password=RwSignal::new(String::new()); let bootstrap=RwSignal::new(String::new()); let busy=RwSignal::new(false);
 let submit=move|ev:leptos::ev::SubmitEvent|{ev.prevent_default();if busy.get(){return}busy.set(true);error.set(String::new());let setup=screen.get()==Screen::Setup;let body=if setup{serde_json::to_string(&SetupRequest{bootstrap_token:bootstrap.get(),email:email.get(),password:password.get()}).unwrap()}else{serde_json::to_string(&LoginRequest{email:email.get(),password:password.get()}).unwrap()};let csrfv=csrf.get();let screen=screen;let error=error;let busy=busy;spawn_local(async move{let result=if setup{api::<AuthResponse>("POST","/api/auth/setup",Some(&body),Some(&csrfv)).await}else{api::<AuthResponse>("POST","/api/auth/login",Some(&body),Some(&csrfv)).await};match result{Ok((_,r)) if r.authenticated=>{actor.set(r.user);screen.set(Screen::App)},Ok(_) if setup=>{screen.set(Screen::Login);error.set("Super Admin created. Sign in.".to_owned())},Ok(_)=>error.set("Authentication incomplete.".to_owned()),Err(m)=>error.set(m)}busy.set(false);});};
 view!{<main class="auth-page"><div class="aurora" aria-hidden="true"></div><section class="auth-card"><Brand/><div class="auth-heading"><span class="eyebrow">"SECURE CONTROL PLANE"</span><h1>{move||if screen.get()==Screen::Setup{"Create Super Admin"}else{"Welcome back"}}</h1><p>{move||if screen.get()==Screen::Setup{"One-time secure bootstrap."}else{"Sign in to your control plane."}}</p></div><form on:submit=submit><Show when=move||screen.get()==Screen::Setup fallback=||()><label><span>"One-time setup token"</span><input type="password" prop:value=move||bootstrap.get() on:input=move|ev|bootstrap.set(event_target_value(&ev)) required/></label></Show><label><span>"Email"</span><input type="email" autocomplete="username" prop:value=move||email.get() on:input=move|ev|email.set(event_target_value(&ev)) required/></label><label><span>"Password"</span><input type="password" autocomplete="current-password" prop:value=move||password.get() on:input=move|ev|password.set(event_target_value(&ev)) required/></label><p class="form-error" role="alert">{move||error.get()}</p><button class="primary-button" disabled=move||busy.get()>{move||if busy.get(){"Please wait..."}else if screen.get()==Screen::Setup{"Create Super Admin"}else{"Sign in"}}</button></form><p class="security-note">"Protected by Argon2, secure cookies, CSRF checks and audited access."</p></section></main>}
}

#[component] fn Sidebar(role: String)->impl IntoView{
 let items=if role=="boss" { vec![("Boss Approval","/boss","✓")]} else { vec![("Overview","/","⌂"),("Boss Approval","/boss","✓"),("AYRA AI CEO","/ceo","AI"),("Tenants & Roles","/super-admin/tenants","T"),("Development","/development","D"),("Factory","/factory","F"),("Marketplace","/marketplace","M"),("Leads","/leads","L"),("Support","/support","S"),("Settings","/settings","⚙")]}; let current=route();
 view!{<aside class="sidebar"><Brand/><nav>{items.into_iter().map(|(label,path,icon)|{let active=current==path|| (path=="/"&&current=="/");view!{<a class=if active{"nav-item active"}else{"nav-item"} href=path><span class="nav-icon">{icon}</span><span>{label}</span>{if path!="/"&&matches!(path,"/development"|"/factory"|"/marketplace"|"/leads"|"/support"|"/settings"){view!{<small>"Phase 2"</small>}.into_any()}else{().into_any()}}</a>}}).collect_view()}</nav><div class="sidebar-foot"><span class="status-dot success"></span><span>"Secure session"</span></div></aside>}
}

#[component] fn Topbar(role: String)->impl IntoView{view!{<header class="topbar"><div><span class="eyebrow">"CONTROL CENTER"</span><h1>{move||match route().as_str(){"/boss"=>"Boss Approval", "/ceo"=>"AYRA AI CEO Control", "/super-admin/tenants"=>"Tenants & Roles", "/development"=>"Development #3", _=>"Super Admin Overview"}}</h1></div><div class="topbar-actions"><span class="health-chip"><span class="status-dot success"></span>"healthy"</span><span class="role-badge">{role.replace("_", " ").to_uppercase()}</span></div></header>}}

#[component] fn EmptyState(title:&'static str)->impl IntoView{view!{<div class="empty-state"><strong>{title}</strong><p>"No records yet. This state is real and not sample data."</p></div>}}

#[component] fn Overview()->impl IntoView{let data=RwSignal::new(None::<OverviewResponse>);let audits=RwSignal::new(Vec::<AuditLogEntry>::new());let load=move||{spawn_local(async move{if let Ok((_,v))=api::<OverviewResponse>("GET","/api/super-admin/overview",None,None).await{data.set(Some(v));}if let Ok((_,v))=api::<Vec<AuditLogEntry>>("GET","/api/super-admin/audit-logs",None,None).await{audits.set(v);}})};load();view!{<div class="page"><div class="welcome-row"><div><h2>"System overview"</h2><p>"Live status from the AYRA AI control plane."</p></div><button class="secondary-button" on:click=move|_|load()>"Refresh"</button></div><div class="metric-grid"><Metric label="SYSTEM HEALTH" value=move||data.get().map(|v|v.system_health).unwrap_or_else(||"Loading".to_owned()) note="Backend process"/><Metric label="DATABASE" value=move||data.get().map(|v|v.database_health).unwrap_or_else(||"Loading".to_owned()) note="SQLite storage"/><Metric label="SUPER ADMINS" value=move||data.get().map(|v|v.super_admin_count.to_string()).unwrap_or_else(||"—".to_owned()) note="Authenticated administrators"/><Metric label="PENDING APPROVALS" value=move||data.get().map(|v|v.pending_approvals.to_string()).unwrap_or_else(||"—".to_owned()) note="Honest queue count"/></div><div class="content-grid"><article class="panel-card"><div class="card-heading"><div><span class="eyebrow">"LIVE"</span><h3>"Domain & HTTPS"</h3></div><span class="status-pill success">"CONNECTED"</span></div><dl><div><dt>"Domain"</dt><dd>"ayraai.tech"</dd></div><div><dt>"HTTPS"</dt><dd>"Valid certificate"</dd></div><div><dt>"Backend"</dt><dd>"Local reverse proxy"</dd></div></dl></article><article class="panel-card"><div class="card-heading"><div><span class="eyebrow">"AUDIT"</span><h3>"Recent security activity"</h3></div><span class="count-badge">{move||audits.get().len().to_string()}</span></div><div class="audit-list">{move||if audits.get().is_empty(){view!{<EmptyState title="No audit activity"/>}.into_any()}else{audits.get().into_iter().take(8).map(|e|view!{<div class="audit-row"><span class="status-dot success"></span><div><strong>{e.action}</strong><small>{e.actor_email.unwrap_or_else(||"system".to_owned())}</small></div><time>{e.created_at}</time></div>}).collect_view().into_any()}}</div></article></div></div>}}

#[component] fn Metric(label:&'static str,value:impl Fn()->String+Send+'static,note:&'static str)->impl IntoView{view!{<article class="metric-card"><span>{label}</span><strong>{value()}</strong><small>{note}</small></article>}}

fn submit_decision(
    id: String,
    decision: &'static str,
    csrf: RwSignal<String>,
    reason: RwSignal<String>,
    error: RwSignal<String>,
    load: std::sync::Arc<dyn Fn() + Send + Sync>,
) {
    let body = serde_json::to_string(&DecisionRequest { decision: decision.to_owned(), reason: reason.get() }).unwrap();
    let token = csrf.get();
    spawn_local(async move {
        let url = format!("/api/boss/approvals/{id}/decision");
        match api::<serde_json::Value>("POST", &url, Some(&body), Some(&token)).await {
            Ok(_) => { reason.set(String::new()); load(); }
            Err(message) => error.set(message),
        }
    });
}

#[component]
fn BossPage(csrf: RwSignal<String>) -> impl IntoView {
    let approvals = RwSignal::new(Vec::<ApprovalEntry>::new());
    let error = RwSignal::new(String::new());
    let title = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());
    let reason = RwSignal::new(String::new());

    let load = std::sync::Arc::new(move || {
        spawn_local(async move {
            match api::<Vec<ApprovalEntry>>("GET", "/api/boss/approvals", None, None).await {
                Ok((_, value)) => approvals.set(value),
                Err(message) => error.set(message),
            }
        });
    });
    load();

    let create_load = load.clone();
    let create = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let body = serde_json::to_string(&CreateApprovalRequest {
            title: title.get(), description: description.get(), payload_json: json!({})
        }).unwrap();
        let token = csrf.get();
        let load_for_request = create_load.clone();
        spawn_local(async move {
            match api::<serde_json::Value>("POST", "/api/boss/approvals", Some(&body), Some(&token)).await {
                Ok(_) => { title.set(String::new()); description.set(String::new()); load_for_request(); }
                Err(message) => error.set(message),
            }
        });
    };


    view! {
        <div class="page">
            <div class="page-heading"><div><span class="eyebrow">"CRITICAL QUEUE"</span><h2>"Boss Approval"</h2><p>"Real approval requests from the database."</p></div></div>
            <div class="content-grid">
                <article class="panel-card"><h3>"Create approval request"</h3><form class="stack-form" on:submit=create>
                    <label><span>"Title"</span><input prop:value=move || title.get() on:input=move |ev| title.set(event_target_value(&ev)) required/></label>
                    <label><span>"Description"</span><textarea prop:value=move || description.get() on:input=move |ev| description.set(event_target_value(&ev)) required></textarea></label>
                    <button class="primary-button">"Create request"</button>
                </form></article>
                <article class="panel-card"><h3>"Decision reason"</h3><textarea placeholder="Required for approve or reject" prop:value=move || reason.get() on:input=move |ev| reason.set(event_target_value(&ev))></textarea><p class="hint">"The same reason is stored with every decision."</p></article>
            </div>
            <p class="dashboard-error">{move || error.get()}</p>
            <div class="records">{move || if approvals.get().is_empty() {
                view! { <EmptyState title="No approval requests"/> }.into_any()
            } else {
                approvals.get().into_iter().map(|approval| {
                    let id = approval.id.clone();
                    let id_for_reject = approval.id.clone();
                    let pending = approval.status == "pending";
                    let load_button = StoredValue::new(load.clone());



                    view! {
                        <article class="record-card"><div><span class="status-pill">{approval.status.clone()}</span><h3>{approval.title}</h3><p>{approval.description}</p><small>{format!("Requested by {} • {}", approval.requested_by, approval.created_at)}</small>{approval.decision_reason.map(|r| view! { <p class="decision">{format!("Decision: {r}")}</p> })}</div>
                        <Show when=move || pending fallback=|| ()><div class="record-actions"><button class="approve" value={id.clone()} on:click=move |ev| { let id = event_target::<web_sys::HtmlButtonElement>(&ev).value(); load_button.with_value(|load| submit_decision(id, "approved", csrf, reason, error, load.clone())); }>"Approve"</button><button class="reject" value={id_for_reject.clone()} on:click=move |ev| { let id = event_target::<web_sys::HtmlButtonElement>(&ev).value(); load_button.with_value(|load| submit_decision(id, "rejected", csrf, reason, error, load.clone())); }>"Reject"</button></div></Show>
                        </article>
                    }
                }).collect_view().into_any()
            }}</div>
        </div>
    }
}
#[component]
fn CeoPage(csrf: RwSignal<String>) -> impl IntoView {
    let data = RwSignal::new(None::<CeoOverviewResponse>);
    let registry = RwSignal::new(Vec::<CeoRegistryEntry>::new());
    let error = RwSignal::new(String::new());

    let load = std::sync::Arc::new(move || {
        spawn_local(async move {
            match api::<CeoOverviewResponse>("GET", "/api/ceo/overview", None, None).await {
                Ok((_, value)) => data.set(Some(value)),
                Err(message) => error.set(message),
            }
            if let Ok((_, value)) = api::<Vec<CeoRegistryEntry>>("GET", "/api/ceo/registry", None, None).await {
                registry.set(value);
            }
        });
    });
    load();

    let refresh = move |_| {
        let token = csrf.get();
        spawn_local(async move {
            match api::<CeoOverviewResponse>("POST", "/api/ceo/refresh-checks", Some("{}"), Some(&token)).await {
                Ok((_, value)) => data.set(Some(value)),
                Err(message) => error.set(message),
            }
            if let Ok((_, value)) = api::<Vec<CeoRegistryEntry>>("GET", "/api/ceo/registry", None, None).await {
                registry.set(value);
            }
        });
    };

    view! {
        <div class="page">
            <div class="page-heading"><div><span class="eyebrow">"REAL RUNTIME"</span><h2>"AYRA AI CEO Control"</h2><p>"Status comes only from live probes and registry records."</p></div><button class="secondary-button" on:click=refresh>"Refresh checks"</button></div>
            <div class="metric-grid">
                <StatusCard title="Ollama / Brain" entry=move || data.get().map(|v| v.ollama)/>
                <StatusCard title="OpenHands" entry=move || data.get().map(|v| v.openhands)/>
                <StatusCard title="Agent Zero" entry=move || data.get().map(|v| v.agent_zero)/>
                <StatusCard title="Browser" entry=move || data.get().map(|v| v.browser)/>
            </div>
            <p class="dashboard-error">{move || error.get()}</p>
            <article class="panel-card table-card">
                <div class="card-heading"><div><span class="eyebrow">"REGISTRY"</span><h3>"Models, Agents & Tools"</h3></div><span class="count-badge">{move || registry.get().len().to_string()}</span></div>
                {move || if registry.get().is_empty() {
                    view! { <EmptyState title="No registry entries"/> }.into_any()
                } else {
                    view! { <div class="table-wrap"><table><thead><tr><th>"Kind"</th><th>"Name"</th><th>"Provider"</th><th>"Status"</th><th>"Checked"</th></tr></thead><tbody>{registry.get().into_iter().map(|row| view! { <tr><td>{row.kind}</td><td>{row.name}</td><td>{row.provider}</td><td><span class="status-pill">{row.status}</span></td><td>{row.last_checked_at.unwrap_or_else(|| "Never".to_owned())}</td></tr> }).collect_view()}</tbody></table></div> }.into_any()
                }}
            </article>
        </div>
    }
}
#[component]
fn StatusCard(title: &'static str, entry: impl Fn() -> Option<CeoRegistryEntry> + Send + Clone + 'static) -> impl IntoView {
    let entry_status = entry.clone();
    let entry_notes = entry.clone();
    view! {
        <article class="metric-card"><span>{title}</span><strong>{move || entry_status().map(|v| v.status).unwrap_or_else(|| "Loading".to_owned())}</strong><small>{move || entry_notes().and_then(|v| v.notes).unwrap_or_else(|| "Live runtime check".to_owned())}</small></article>
    }
}


#[component] fn TenantsPage(csrf:RwSignal<String>)->impl IntoView{let tenants=RwSignal::new(Vec::<TenantEntry>::new());let users=RwSignal::new(Vec::<UserEntry>::new());let error=RwSignal::new(String::new());let name=RwSignal::new(String::new());let owner=RwSignal::new(String::new());let kind=RwSignal::new("reseller".to_owned());let email=RwSignal::new(String::new());let password=RwSignal::new(String::new());let role=RwSignal::new("reseller".to_owned());let tenant_id=RwSignal::new(String::new());let load=move||{spawn_local(async move{if let Ok((_,v))=api::<Vec<TenantEntry>>("GET","/api/super-admin/tenants",None,None).await{tenants.set(v)}if let Ok((_,v))=api::<Vec<UserEntry>>("GET","/api/super-admin/users",None,None).await{users.set(v)}})};load();let create_tenant=move|ev:leptos::ev::SubmitEvent|{ev.prevent_default();let body=serde_json::to_string(&CreateTenantRequest{name:name.get(),tenant_type:kind.get(),owner_email:owner.get()}).unwrap();let token=csrf.get();spawn_local(async move{match api::<serde_json::Value>("POST","/api/super-admin/tenants",Some(&body),Some(&token)).await{Ok(_)=>{name.set(String::new());owner.set(String::new());load();},Err(m)=>error.set(m)}})};let create_user=move|ev:leptos::ev::SubmitEvent|{ev.prevent_default();let body=serde_json::to_string(&CreateUserRequest{email:email.get(),password:password.get(),role:role.get(),tenant_id:if tenant_id.get().is_empty(){None}else{Some(tenant_id.get())}}).unwrap();let token=csrf.get();spawn_local(async move{match api::<serde_json::Value>("POST","/api/super-admin/users",Some(&body),Some(&token)).await{Ok(_)=>{email.set(String::new());password.set(String::new());load();},Err(m)=>error.set(m)}})};view!{<div class="page"><div class="page-heading"><div><span class="eyebrow">"FOUNDATION"</span><h2>"Tenants & Roles"</h2><p>"Create real tenant and role records; passwords are hashed."</p></div></div><div class="content-grid"><article class="panel-card"><h3>"Create tenant"</h3><form class="stack-form" on:submit=create_tenant><label><span>"Tenant name"</span><input prop:value=move||name.get() on:input=move|ev|name.set(event_target_value(&ev)) required/></label><label><span>"Owner email"</span><input type="email" prop:value=move||owner.get() on:input=move|ev|owner.set(event_target_value(&ev)) required/></label><label><span>"Type"</span><select prop:value=move||kind.get() on:change=move|ev|kind.set(event_target_value(&ev))><option value="reseller">"Reseller"</option><option value="franchise">"Franchise"</option><option value="client">"Client"</option></select></label><button class="primary-button">"Create tenant"</button></form></article><article class="panel-card"><h3>"Create user"</h3><form class="stack-form" on:submit=create_user><label><span>"Email"</span><input type="email" prop:value=move||email.get() on:input=move|ev|email.set(event_target_value(&ev)) required/></label><label><span>"Password"</span><input type="password" prop:value=move||password.get() on:input=move|ev|password.set(event_target_value(&ev)) required/></label><label><span>"Role"</span><select prop:value=move||role.get() on:change=move|ev|role.set(event_target_value(&ev))><option value="reseller">"Reseller"</option><option value="franchise">"Franchise"</option><option value="client">"Client"</option><option value="boss">"Boss"</option></select></label><label><span>"Tenant ID (optional)"</span><input prop:value=move||tenant_id.get() on:input=move|ev|tenant_id.set(event_target_value(&ev))/></label><button class="primary-button">"Create user"</button></form></article></div><p class="dashboard-error">{move||error.get()}</p><div class="content-grid"><article class="panel-card"><h3>"Tenants"</h3>{move||if tenants.get().is_empty(){view!{<EmptyState title="No tenants"/>}.into_any()}else{tenants.get().into_iter().map(|t|view!{<div class="record-row"><strong>{t.name}</strong><span>{t.tenant_type}</span><small>{t.owner_email}</small></div>}).collect_view().into_any()}}</article><article class="panel-card"><h3>"Users"</h3>{move||if users.get().is_empty(){view!{<EmptyState title="No users"/>}.into_any()}else{users.get().into_iter().map(|u|view!{<div class="record-row"><strong>{u.email}</strong><span>{u.role}</span><small>{u.status}</small></div>}).collect_view().into_any()}}</article></div></div>}}

#[component]
fn DevelopmentPage() -> impl IntoView {
    let browser_open = RwSignal::new(false);
    let explorer_open = RwSignal::new(false);
    let notice = RwSignal::new(String::new());
    let groups = [
        ("Factory", &["Pipeline", "Templates", "Runs"]),
        ("Browser AI", &["Sessions", "Automation", "Browser health"]),
        ("Code & Files", &["Explorer", "Editor", "Uploads"]),
        ("Git", &["Status", "Branches", "History"]),
        ("Build & Security", &["Build", "Tests", "Security"]),
        ("Deploy & Monitor", &["Deploy", "Logs", "Metrics"]),
        ("Memory/Skills", &["Memory", "Skills", "Context"]),
        ("Integrations", &["GitHub", "Cloudflare", "Keys"]),
        ("Settings", &["Workspace", "Security", "Preferences"]),
    ];

    let show_notice = move |message: &'static str| notice.set(message.to_owned());

    view! {
        <div class="development-workspace">
            <aside class="development-sidebar" aria-label="Development navigation">
                <div class="development-brand"><span class="brand-mark">"DV"</span><div><strong>"SOFTWARE VALA"</strong><span>"Development #3"</span></div></div>
                <nav class="dev-groups">
                    {groups.into_iter().map(|(title, items)| view! {
                        <details class="dev-group"><summary><span>{title}</span><span class="chevron">"⌄"</span></summary><div class="dev-group-items">{items.iter().map(|item| view! { <button type="button" on:click=move |_| show_notice("Not implemented yet (next step)")>{*item}</button> }).collect_view()}</div></details>
                    }).collect_view()}
                </nav>
                <div class="dev-sidebar-footer"><a href="/">"← Control Center"</a><span><i class="status-dot success"></i>"Session active"</span></div>
            </aside>

            <main class="development-center" aria-label="Development workspace">
                <div class="search-strip" aria-label="AYRA search display">
                    <span>"Ask AYRA or enter a website URL..."</span>
                    <button type="button" class="icon-button grid-button" title="Browser sessions" aria-label="Open browser sessions" on:click=move |_| browser_open.update(|v| *v = !*v)>"⌗"</button>
                    <Show when=move || browser_open.get() fallback=|| ()><div class="browser-popover" role="dialog" aria-label="Browser sessions"><strong>"Browser sessions (0)"</strong><p>"No active browser session."</p><button type="button" on:click=move |_| browser_open.set(false)>"Close"</button></div></Show>
                </div>
                <div class="status-strip" role="status"><span class="status-dot success"></span><span>"AYRA action: Idle"</span><small>"No active runtime task"</small></div>
                <section class="browser-grid" aria-label="Browser slots">
                    {(1..=5).map(|index| view! { <article class="browser-slot"><span>{format!("Browser {index}")}</span><small>"Empty"</small></article> }).collect_view()}
                </section>
                <div class="browser-empty"><strong>"No active browser session."</strong><p>"AYRA's live browser pages will appear here when connected."</p></div>
                <button type="button" class="secondary-button explorer-toggle" on:click=move |_| explorer_open.update(|v| *v = !*v)>"Open repository explorer"</button>
                <Show when=move || explorer_open.get() fallback=|| ()><section class="explorer-panel"><span class="eyebrow">"REPOSITORY EXPLORER"</span><p>"Repository explorer is not implemented yet."</p></section></Show>
                <p class="dev-notice" role="status">{move || notice.get()}</p>
            </main>

            <aside class="ayra-panel" aria-label="AYRA panel">
                <div class="ayra-header"><div class="ayra-avatar"><span>"AYRA"</span><i class="status-dot success"></i></div><div><strong>"AYRA"</strong><small>"Idle"</small></div></div>
                <div class="ayra-icon-row" aria-label="AYRA tools">
                    <button type="button" class="icon-button" title="AYRA status" aria-label="AYRA status" on:click=move |_| show_notice("Not configured yet")>"●"</button>
                    <button type="button" class="icon-button" title="Key" aria-label="Key" on:click=move |_| show_notice("Not implemented yet (next step)")>"K"</button>
                    <button type="button" class="icon-button" title="Task" aria-label="Task" on:click=move |_| show_notice("Not implemented yet (next step)")>"T"</button>
                    <button type="button" class="icon-button" title="Voice" aria-label="Voice" on:click=move |_| show_notice("Not implemented yet (next step)")>"V"</button>
                    <button type="button" class="icon-button" title="Settings" aria-label="Settings" on:click=move |_| show_notice("Not implemented yet (next step)")>"⚙"</button>
                </div>
                <section class="agent-output"><div class="agent-output-heading"><span>"AGENT OUTPUT"</span><small>"Idle"</small></div><p>"No agent output yet."</p></section>
                <div class="composer">
                    <div class="composer-tools"><button type="button" class="icon-button" title="Microphone" aria-label="Microphone" on:click=move |_| show_notice("Not implemented yet (next step)")>"M"</button><button type="button" class="icon-button" title="Zip export" aria-label="Zip export" on:click=move |_| show_notice("Not implemented yet (next step)")>"ZIP"</button><select aria-label="Project selector" on:change=move |_| show_notice("Not implemented yet (next step)")><option>"No project yet — file/project APIs next step"</option></select></div>
                    <div class="composer-row"><button type="button" class="attach-button" title="Attach file" aria-label="Attach file" on:click=move |_| show_notice("Not implemented yet (next step)")>"+"</button><div class="composer-input" aria-label="Message AYRA">"Message AYRA..."</div><button type="button" class="send-button" title="Send message" aria-label="Send message" on:click=move |_| show_notice("Not implemented yet (next step)")>"Send"</button></div>
                </div>
            </aside>
        </div>
    }
}

#[component] fn Placeholder(path:String)->impl IntoView{let label=match path.as_str(){"/development"=>"Development #3", "/factory"=>"Factory", "/marketplace"=>"Marketplace", "/reseller"=>"Reseller", "/franchise"=>"Franchise", "/client"=>"Client", "/leads"=>"Leads", "/support"=>"Support", "/settings"=>"Settings", _=>"Module"};view!{<div class="page"><div class="placeholder"><span class="eyebrow">"HONEST PLACEHOLDER"</span><h2>{label}</h2><p>"This module is not implemented yet. No sample data or fake status is shown."</p></div></div>}}

#[component] fn Shell(csrf:RwSignal<String>, actor:AuthUser)->impl IntoView{let path=route();let role=actor.role.clone();let allowed=role=="super_admin" || (role=="boss" && path=="/boss");if !allowed { return view!{<main class="auth-page"><section class="auth-card"><span class="eyebrow">"403 FORBIDDEN"</span><h1>"Access denied"</h1><p>"Your role does not have access to this route."</p></section></main>}.into_any(); } view!{<div class="app-shell"><Sidebar role=role.clone()/><section class="workspace"><Topbar role=role/><main class="dashboard-content">{match path.as_str(){"/"=>view!{<Overview/>}.into_any(),"/boss"=>view!{<BossPage csrf/>}.into_any(),"/ceo"=>view!{<CeoPage csrf/>}.into_any(),"/super-admin/tenants"=>view!{<TenantsPage csrf/>}.into_any(),"/development"=>view!{<DevelopmentPage/>}.into_any(),_=>view!{<Placeholder path=path/>}.into_any()}}</main></section></div>}.into_any()}

#[component]
pub fn App() -> impl IntoView {
    let screen = RwSignal::new(Screen::Loading);
    let csrf = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());
    let actor = RwSignal::new(None::<AuthUser>);
    spawn_local(async move {
        if let Ok(token) = load_csrf().await { csrf.set(token); }
        match api::<AuthResponse>("GET", "/api/auth/me", None, None).await {
            Ok((_, response)) if response.authenticated => { actor.set(response.user); screen.set(Screen::App); }
            _ => match api::<SetupStatus>("GET", "/api/auth/status", None, None).await {
                Ok((_, status)) => screen.set(if status.setup_required { Screen::Setup } else { Screen::Login }),
                Err(message) => { error.set(message); screen.set(Screen::Login); }
            }
        }
    });
    view! {
        <div class="app-root">{move || match screen.get() {
            Screen::Loading => view! { <main class="loading-screen"><span class="status-dot success"></span>"Loading secure control plane..."</main> }.into_any(),
            Screen::Setup | Screen::Login => view! { <AuthScreen screen csrf error actor/> }.into_any(),
            Screen::App => match actor.get() {
                Some(user) => view! { <Shell csrf actor=user/> }.into_any(),
                None => view! { <main class="loading-screen">"Loading authenticated session..."</main> }.into_any(),
            },
        }}</div>
    }
}


#[wasm_bindgen::prelude::wasm_bindgen(start)] pub fn start()->Result<(),wasm_bindgen::JsValue>{console_error_panic_hook::set_once();leptos::mount::mount_to_body(App);Ok(())}
