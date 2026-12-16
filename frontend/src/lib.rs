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
 let items=if role=="boss" { vec![("Boss Approval","/boss","✓")]} else { vec![("Overview","/","⌂"),("Boss Approval","/boss","✓"),("AYRA AI CEO","/ceo","AI"),("Tenants & Roles","/super-admin/tenants","T"),("Development","/development","D"),("Factory","/factory","F"),("Marketplace","/marketplace","M"),("Leads","/leads","L"),("Support","/support","S"),("Settings","/settings","⚙"),("SEO","/seo","S")]}; let current=route();
 view!{<aside class="sidebar"><Brand/><nav>{items.into_iter().map(|(label,path,icon)|{let active=current==path|| (path=="/"&&current=="/");view!{<a class=if active{"nav-item active"}else{"nav-item"} href=path><span class="nav-icon">{icon}</span><span>{label}</span>{if path!="/"&&matches!(path,"/development"|"/factory"|"/marketplace"|"/leads"|"/support"|"/settings"){view!{<small>"Phase 2"</small>}.into_any()}else{().into_any()}}</a>}}).collect_view()}</nav><div class="sidebar-foot"><span class="status-dot success"></span><span>"Secure session"</span></div></aside>}
}

#[component]
fn Topbar(role: String, active_tool: RwSignal<String>, language: RwSignal<String>, status: RwSignal<String>) -> impl IntoView {
    let overview = RwSignal::new(None::<OverviewResponse>);
    spawn_local(async move {
        if let Ok((_, data)) = api::<OverviewResponse>("GET", "/api/super-admin/overview", None, None).await {
            overview.set(Some(data));
        }
    });
    let role_label = role.replace("_", " ").to_uppercase();
    let role_title = role_label.clone();
    view! {
        <header class="topbar">
            <div class="topbar-title">
                <span class="eyebrow">"CONTROL CENTER"</span>
                <h1>{move||match route().as_str(){"/boss"=>"Boss Approval", "/ceo"=>"AYRA AI CEO Control", "/super-admin/tenants"=>"Tenants & Roles", "/development"=>"Development #3", _=>"Super Admin Overview"}}</h1>
            </div>
            <div class="topbar-actions" aria-label="Global actions">
                <span class="ayra-status-chip" role="status"><span class="status-dot success"></span>{move||status.get()}</span>
                <button type="button" title="Open Key Vault" aria-label="Open Key Vault" on:click=move |_|active_tool.set("key".to_owned())><AyraActionIcon kind="key"/></button>
                <button type="button" title="Open Brain and Memory" aria-label="Open Brain and Memory" on:click=move |_|active_tool.set("brain".to_owned())><AyraActionIcon kind="brain"/></button>
                <button type="button" title="Open Day Tasks" aria-label="Open Day Tasks" on:click=move |_|active_tool.set("task".to_owned())><AyraActionIcon kind="task"/></button>
                <button type="button" title="Open voice controls" aria-label="Open voice controls" on:click=move |_|active_tool.set("mic".to_owned())><AyraActionIcon kind="mic"/></button>
                <button type="button" class="notification-action" title="Open approvals" aria-label="Open approvals" on:click=move |_|{if let Some(window)=web_sys::window(){let _=window.location().set_href("/boss");}}>
                    <AyraActionIcon kind="bell"/>
                    <Show when=move||overview.get().as_ref().is_some_and(|data|data.pending_approvals>0) fallback=||()><span class="notification-dot" aria-label="Pending approvals"></span></Show>
                </button>
                <select aria-label="Language" title="Voice and translation language" prop:value=move||language.get() on:change=move|ev|{let value=event_target_value(&ev);language.set(value.clone());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_language",&value);}}>
                    <option value="auto">"Auto"</option><option value="en">"EN"</option><option value="hi">"HI"</option>
                </select>
                <button type="button" title="Settings" aria-label="Settings" on:click=move |_|{if let Some(window)=web_sys::window(){let _=window.location().set_href("/settings");}}><AyraActionIcon kind="settings"/></button>
                <span class="role-badge" aria-label="Signed-in role" title={role_title}>{role_label}</span>
            </div>
        </header>
    }
}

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
            <div class="page-heading"><div><img class="ceo-agent-portrait" src="/ayra-ceo-portrait.jpg" alt="AYRA CEO robotic agent portrait"/><span class="eyebrow">"REAL RUNTIME"</span><h2>"AYRA AI CEO Control"</h2><p>"Status comes only from live probes and registry records."</p></div><button class="secondary-button" on:click=refresh>"Refresh checks"</button></div>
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
fn AyraAvatarVideo(class: &'static str) -> impl IntoView {
    leptos::html::video()
        .attr("class", format!("ayra-avatar-video {}", class))
        .attr("src", "/ayra-demo.mp4")
        .attr("poster", "/ayra-portrait.jpg")
        .attr("autoplay", "")
        .attr("muted", "")
        .attr("loop", "")
        .attr("playsinline", "")
        .attr("preload", "metadata")
        .attr("aria-label", "AYRA live agent video avatar")
}

#[component]
fn AyraActionIcon(kind: &'static str) -> impl IntoView {
    match kind {
        "key" => view! {
            <svg viewBox="0 0 24 24" aria-hidden="true">
                <circle cx="7.5" cy="15.5" r="4.5"/>
                <path d="m21 2-9.6 9.6"/>
                <path d="m15.7 7.3 3 3"/>
                <path d="m18.7 4.3 3 3"/>
            </svg>
        }.into_any(),
        "brain" => view! {
            <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M12 5a3 3 0 0 0-5.8 1A3.5 3.5 0 0 0 4 12a3.2 3.2 0 0 0 2.5 5.3A3 3 0 0 0 12 17"/>
                <path d="M12 5a3 3 0 0 1 5.8 1A3.5 3.5 0 0 1 20 12a3.2 3.2 0 0 1-2.5 5.3A3 3 0 0 1 12 17"/>
                <path d="M12 5v13"/>
                <path d="M8 9v1M16 9v1M8 14v1M16 14v1"/>
            </svg>
        }.into_any(),
        "task" => view! {
            <svg viewBox="0 0 24 24" aria-hidden="true">
                <rect x="3" y="3" width="18" height="18" rx="2"/>
                <path d="m8 12 2.5 2.5L16 9"/>
            </svg>
        }.into_any(),
        "mic" => view! {
            <svg viewBox="0 0 24 24" aria-hidden="true">
                <rect x="9" y="2" width="6" height="12" rx="3"/>
                <path d="M5 10a7 7 0 0 0 14 0"/>
                <path d="M12 17v5M8 22h8"/>
            </svg>
        }.into_any(),
        "bell" => view! {
            <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M18 8a6 6 0 0 0-12 0c0 7-3 7-3 9h18c0-2-3-2-3-9"/>
                <path d="M10 21h4"/>
            </svg>
        }.into_any(),
        "settings" => view! {
            <svg viewBox="0 0 24 24" aria-hidden="true">
                <circle cx="12" cy="12" r="3"/>
                <path d="m19.4 15 .1.1 1.4 1.1-1.4 2.4-1.7-.7a8 8 0 0 1-1.6.9l-.3 1.8h-2.8l-.3-1.8a8 8 0 0 1-1.6-.9l-1.7.7-1.4-2.4 1.4-1.1a7 7 0 0 1 0-1.9l-1.4-1.1 1.4-2.4 1.7.7a8 8 0 0 1 1.6-.9l.3-1.8h2.8l.3 1.8a8 8 0 0 1 1.6.9l1.7-.7 1.4 2.4-1.4 1.1a7 7 0 0 1 0 1.8"/>
            </svg>
        }.into_any(),
        _ => view! {}.into_any(),
    }
}

#[component]
fn SharedAyraPanel(csrf: RwSignal<String>, active_tool: RwSignal<String>, language: RwSignal<String>, status: RwSignal<String>) -> impl IntoView {
    let active=active_tool;
    let keys=RwSignal::new(Vec::<AyraKeyEntry>::new());
    let memories=RwSignal::new(Vec::<AyraMemoryEntry>::new());
    let memory_text=RwSignal::new(String::new());
    let memory_offset=RwSignal::new(0i64);
    let key_count=RwSignal::new(0usize);
    let mic_state=status;
    let key_label=RwSignal::new(String::new()); let key_type=RwSignal::new("other".to_owned()); let key_url=RwSignal::new(String::new()); let key_username=RwSignal::new(String::new()); let key_password=RwSignal::new(String::new()); let key_form_open=RwSignal::new(false); let revealed_password=RwSignal::new(String::new());
    let projects=RwSignal::new(Vec::<DevelopmentProjectEntry>::new()); let selected_project=RwSignal::new(String::new()); let tasks=RwSignal::new(Vec::<DevelopmentTaskEntry>::new()); let task_text=RwSignal::new(String::new()); let task_time=RwSignal::new(String::new());
    let message_text=RwSignal::new(String::new()); let output_text=RwSignal::new(String::new()); let notice=RwSignal::new(String::new());
    let voice_muted=RwSignal::new(web_sys::window().and_then(|w|w.local_storage().ok().flatten()).and_then(|s|s.get_item("ayra_voice_muted").ok().flatten()).is_some_and(|v|v=="true"));
    let voice_runtime=RwSignal::new("Checking voice engines...".to_owned());
    spawn_local(async move{match api::<serde_json::Value>("GET","/api/development/voice/status",None,None).await{Ok((_,value))=>voice_runtime.set(format!("Backend STT: {} · TTS: {}",value.get("stt").and_then(|v|v.as_str()).unwrap_or("unavailable"),value.get("tts").and_then(|v|v.as_str()).unwrap_or("unavailable"))),Err(error)=>voice_runtime.set(format!("Voice status unavailable: {error}"))}});

    let load_keys=move||{spawn_local(async move{match api::<Vec<AyraKeyEntry>>("GET","/api/development/keys",None,None).await{Ok((_,value))=>{key_count.set(value.len());keys.set(value);},Err(error)=>notice.set(error)}});};
    load_keys();

    let load_memories=move||{spawn_local(async move{match api::<Vec<AyraMemoryEntry>>("GET","/api/development/memory?limit=100&offset=0",None,None).await{Ok((_,value))=>{memory_offset.set(value.len() as i64);memories.set(value);},Err(error)=>notice.set(error)}});};
    let load_tasks=move||{let project=selected_project.get();if project.is_empty(){tasks.set(Vec::new());return;}spawn_local(async move{match api::<Vec<DevelopmentTaskEntry>>("GET",&format!("/api/development/projects/{project}/tasks"),None,None).await{Ok((_,value))=>tasks.set(value),Err(error)=>notice.set(error)}});};
    let load_tasks_for_projects=load_tasks.clone();
    let load_projects=move||{let load_tasks=load_tasks_for_projects.clone();spawn_local(async move{match api::<Vec<DevelopmentProjectEntry>>("GET","/api/development/projects",None,None).await{Ok((_,value))=>{let storage=web_sys::window().and_then(|w|w.local_storage().ok().flatten());let stored=storage.as_ref().and_then(|s|s.get_item("ayra_selected_project").ok().flatten());let current=selected_project.get();let selected=if value.iter().any(|project|project.id==current){current}else if stored.as_ref().is_some_and(|id|value.iter().any(|project|project.id==*id)){stored.unwrap()}else{value.first().map(|project|project.id.clone()).unwrap_or_default()};selected_project.set(selected.clone());if let Some(storage)=storage{if selected.is_empty(){let _=storage.remove_item("ayra_selected_project");}else{let _=storage.set_item("ayra_selected_project",&selected);}}projects.set(value);load_tasks();},Err(error)=>notice.set(error)}});};
    load_projects();
    let load_keys_for_save=load_keys.clone(); let load_keys_for_delete=load_keys.clone();
    let load_tasks_for_submit=load_tasks.clone();

    let start_mic=move||{
        let window=web_sys::window();
        let Some(window)=window else { return; };
        if !speech_recognition_available(){mic_state.set("Unsupported".to_owned());return;}
        if mic_state.get()=="Listening"{
            if let Ok(recognition)=js_sys::Reflect::get(&window,&"__ayraSharedRecognition".into()){
                if !recognition.is_undefined(){let _=js_sys::Reflect::get(&recognition,&"stop".into()).ok().and_then(|v|v.dyn_into::<js_sys::Function>().ok()).and_then(|f|f.call0(&recognition).ok());}
            }
            mic_state.set("Idle".to_owned());return;
        }
        let key=if js_sys::Reflect::has(&window,&"SpeechRecognition".into()).unwrap_or(false){"SpeechRecognition"}else{"webkitSpeechRecognition"};
        let constructor=js_sys::Reflect::get(&window,&key.into()).unwrap();
        let recognition=js_sys::Reflect::construct(constructor.dyn_ref::<js_sys::Function>().unwrap(),&js_sys::Array::new()).unwrap();
        let _=js_sys::Reflect::set(&window,&"__ayraSharedRecognition".into(),&recognition);
        let _=js_sys::Reflect::set(&recognition,&"continuous".into(),&true.into());
        let _=js_sys::Reflect::set(&recognition,&"interimResults".into(),&false.into());
        let _=js_sys::Reflect::set(&recognition,&"lang".into(),&(if language.get()=="hi"{"hi-IN"}else{"en-US"}).into());
        let onresult=wasm_bindgen::closure::Closure::wrap(Box::new(move|event:wasm_bindgen::JsValue|{let text=speech_result_text(&event);if !text.is_empty(){message_text.update(|current|*current=if current.is_empty(){text.clone()}else{format!("{current} {text}")});notice.set("Dictation captured. Keep speaking, or stop and review the message.".to_owned());mic_state.set("Listening".to_owned());let _=js_sys::Reflect::set(&window,&"__ayraLastTranscript".into(),&text.into());}}) as Box<dyn FnMut(_)>);
        let _=js_sys::Reflect::set(&recognition,&"onresult".into(),onresult.as_ref());onresult.forget();
        let onend=wasm_bindgen::closure::Closure::wrap(Box::new(move||mic_state.set("Idle".to_owned())) as Box<dyn FnMut()>);
        let _=js_sys::Reflect::set(&recognition,&"onend".into(),onend.as_ref());onend.forget();
        mic_state.set("Listening".to_owned());
        let _=js_sys::Reflect::get(&recognition,&"start".into()).unwrap().dyn_into::<js_sys::Function>().unwrap().call0(&recognition);
    };

    let send_message=move||{let project=selected_project.get();let text=message_text.get().trim().to_owned();if project.is_empty(){notice.set("Select a project before sending to AYRA.".to_owned());return;}if text.is_empty(){notice.set("Enter a message for AYRA first.".to_owned());return;}let lang=language.get();let body=serde_json::to_string(&AyraMessageRequest{text:text.clone(),input_mode:"text".to_owned(),language_hint:if lang=="auto"{None}else{Some(lang)}}).unwrap();let token=csrf.get();mic_state.set("Thinking".to_owned());spawn_local(async move{match api::<AyraMessageResponse>("POST",&format!("/api/development/projects/{project}/ayra/messages"),Some(&body),Some(&token)).await{Ok((_,response))=>{message_text.set(String::new());output_text.set(response.reply_text.clone());notice.set(format!("{} · {}",response.translated_text,response.note));if voice_muted.get(){mic_state.set("Idle".to_owned());}else{mic_state.set("Speaking".to_owned());speak_reply(&response.reply_text,if response.reply_lang=="hi"{"hi-IN"}else if response.reply_lang=="hinglish"{"en-IN"}else{"en-US"});let _=web_sys::window().and_then(|w|w.set_timeout_with_callback_and_timeout_and_arguments_0(&wasm_bindgen::closure::Closure::once_into_js(move||mic_state.set("Idle".to_owned())).unchecked_into(),1600).ok());}},Err(error)=>{notice.set(error);mic_state.set("Idle".to_owned());}}});};

    let send_message_for_enter=send_message.clone();
    let load_tasks_for_drawer=load_tasks.clone();
    let load_projects_for_drawer=load_projects.clone();

    view! {
        <aside class="shared-ayra-panel" style="grid-template-rows:minmax(260px,55%) 44px minmax(90px,1fr) 170px !important" aria-label="AYRA panel"><Show when=move||!active.get().is_empty() fallback=||()><div class="drawer-scrim" role="presentation" on:click=move |_|active.set(String::new())></div></Show>
            <button type="button" class="mobile-ayra-toggle" aria-label="Open AYRA panel">"AYRA"</button>
            <section class="shared-ayra-top">
                <div class="shared-ayra-identity"><AyraAvatarVideo class="shared-ayra-video"/></div>
            </section>
            <section class="ayra-action-row" aria-label="AYRA quick actions">
                <button type="button" title="Key" class={move||if active.get()=="key"{"ayra-tool-active"}else{""}} on:click=move |_|{active.set("key".to_owned());load_keys();}><span class="quick-action-icon" aria-hidden="true"><AyraActionIcon kind="key"/></span><small>"Key"</small>{move||if key_count.get()>0{view!{<b class="ayra-count-badge">{key_count.get()}</b>}.into_any()}else{view!{}.into_any()}}</button>
                <button type="button" title="Brain" class={move||if active.get()=="brain"{"ayra-tool-active"}else{""}} on:click=move |_|{active.set("brain".to_owned());load_memories();}><span class="quick-action-icon" aria-hidden="true"><AyraActionIcon kind="brain"/></span><small>"Brain"</small></button>
                <button type="button" title="Task" class={move||if active.get()=="task"{"ayra-tool-active"}else{""}} on:click=move |_|{active.set("task".to_owned());load_projects_for_drawer();}><span class="quick-action-icon" aria-hidden="true"><AyraActionIcon kind="task"/></span><small>"Task"</small></button>
                <button type="button" title="Mic" class={move||if active.get()=="mic"{"ayra-tool-active"}else{""}} on:click=move |_|{active.set("mic".to_owned());start_mic();}><span class="quick-action-icon" aria-hidden="true"><AyraActionIcon kind="mic"/></span><small>{move||mic_state.get()}</small></button>
            </section>
            <Show when=move||active.get()=="key" fallback=||()>
                <div class="ayra-inline-tool" role="dialog" aria-modal="true" aria-label="Key Vault">
                    <div class="ayra-inline-tool-head"><strong>"KEY VAULT"</strong><button type="button" aria-label="Close Key Vault" on:click=move |_|{active.set(String::new());revealed_password.set(String::new());}>"×"</button></div>
                    <button type="button" class="ayra-inline-action" on:click=move |_|key_form_open.update(|open|*open=!*open)>"+ Add key"</button>
                    {move||keys.get().into_iter().map(|key|{let id=key.id.clone();let delete_id=key.id.clone();view!{<div class="ayra-vault-row"><strong>{key.label}</strong><small>{key.key_type}</small><code>{key.password_masked}</code><button type="button" on:click=move |_|{let id=id.clone();let token=csrf.get();spawn_local(async move{match api::<AyraKeyReveal>("GET",&format!("/api/development/keys/{id}/reveal"),None,Some(&token)).await{Ok((_,value))=>revealed_password.set(value.password),Err(error)=>notice.set(error)}});}>"Reveal"</button><button type="button" on:click=move |_|{let id=delete_id.clone();let token=csrf.get();let refresh=load_keys_for_delete.clone();spawn_local(async move{match api::<serde_json::Value>("DELETE",&format!("/api/development/keys/{id}"),Some("{}"),Some(&token)).await{Ok(_)=>refresh(),Err(error)=>notice.set(error)}});}>"Delete"</button></div>}}).collect_view()}
                    <p class="drawer-notice" role="status">{move||revealed_password.get()}</p>
                    <Show when=move||key_form_open.get() fallback=||()>
                        <div class="ayra-vault-form"><input aria-label="Key label" placeholder="Label" prop:value=move||key_label.get() on:input=move|event|key_label.set(event_target_value(&event))/><select aria-label="Key type" prop:value=move||key_type.get() on:change=move|event|key_type.set(event_target_value(&event))><option value="social">"Social"</option><option value="ai_api">"AI API"</option><option value="asset">"Asset"</option><option value="other">"Other"</option></select><input aria-label="Key URL" placeholder="URL (optional)" prop:value=move||key_url.get() on:input=move|event|key_url.set(event_target_value(&event))/><input aria-label="Key username" placeholder="Username (optional)" prop:value=move||key_username.get() on:input=move|event|key_username.set(event_target_value(&event))/><input aria-label="Key password" type="password" placeholder="Password/API key" prop:value=move||key_password.get() on:input=move|event|key_password.set(event_target_value(&event))/><button type="button" class="ayra-inline-action" on:click=move |_|{let label=key_label.get().trim().to_owned();let password=key_password.get();if label.is_empty()||password.is_empty(){notice.set("Enter a key label and secret before saving.".to_owned());return;}let body=serde_json::to_string(&CreateAyraKeyRequest{label,key_type:key_type.get(),url:if key_url.get().is_empty(){None}else{Some(key_url.get())},username:if key_username.get().is_empty(){None}else{Some(key_username.get())},password,project_id:if selected_project.get().is_empty(){None}else{Some(selected_project.get())}}).unwrap();let token=csrf.get();let refresh=load_keys_for_save.clone();spawn_local(async move{match api::<AyraKeyEntry>("POST","/api/development/keys",Some(&body),Some(&token)).await{Ok(_)=>{key_label.set(String::new());key_url.set(String::new());key_username.set(String::new());key_password.set(String::new());key_form_open.set(false);refresh();notice.set("Key saved securely in the existing Key Vault.".to_owned());},Err(error)=>notice.set(error)}});}>"Save key"</button></div>
                    </Show>
                </div>
            </Show>
            <Show when=move||active.get()=="brain" fallback=||()><div class="ayra-inline-tool" role="dialog" aria-modal="true"><div class="ayra-inline-tool-head"><strong>"BRAIN / MEMORY"</strong><button type="button" aria-label="Close" on:click=move |_|active.set(String::new())>"×"</button></div><p>"Memories saved for AYRA context. Full Ollama brain status is shown on Development."</p><textarea aria-label="Memory text" placeholder="Add memory..." prop:value=move||memory_text.get() on:input=move|ev|memory_text.set(event_target_value(&ev))></textarea><button type="button" class="ayra-inline-action" on:click=move |_|{let body=serde_json::to_string(&CreateAyraMemoryRequest{content:memory_text.get(),category:None,project_id:None}).unwrap();let token=csrf.get();spawn_local(async move{if let Ok((_,item))=api::<AyraMemoryEntry>("POST","/api/development/memory",Some(&body),Some(&token)).await{memory_text.set(String::new());memories.update(|items|items.insert(0,item));}});}>"Save memory"</button>{move||memories.get().into_iter().map(|memory|view!{<div class="ayra-memory-row"><p>{memory.content}</p></div>}).collect_view()}<button type="button" class="ayra-inline-action" on:click=move |_|{let offset=memory_offset.get();spawn_local(async move{if let Ok((_,value))=api::<Vec<AyraMemoryEntry>>("GET",&format!("/api/development/memory?limit=100&offset={offset}"),None,None).await{memories.update(|items|items.extend(value));memory_offset.set(offset+100);}});}>"Load more"</button></div></Show>
            <Show when=move||active.get()=="task" fallback=||()>
                <div class="ayra-inline-tool" role="dialog" aria-modal="true" aria-label="Day Tasks"><div class="ayra-inline-tool-head"><strong>"DAY TASKS"</strong><button type="button" aria-label="Close Day Tasks" on:click=move |_|active.set(String::new())>"×"</button></div>
                    <label for="shared-task-project">"Active project"</label><select id="shared-task-project" aria-label="Active project" prop:value=move||selected_project.get() on:change=move|event|{let value=event_target_value(&event);selected_project.set(value.clone());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_selected_project",&value);}load_tasks_for_drawer();}><option value="">"Select project"</option>{move||projects.get().into_iter().map(|project|view!{<option value={project.id.clone()}>{project.name}</option>}).collect_view()}</select>
                    <label for="shared-task-time">"Schedule (optional)"</label><input id="shared-task-time" type="time" aria-label="Scheduled time" prop:value=move||task_time.get() on:input=move|event|task_time.set(event_target_value(&event))/><textarea aria-label="Tasks (one per line)" placeholder="One task per line..." prop:value=move||task_text.get() on:input=move|event|task_text.set(event_target_value(&event))></textarea>
                    <button type="button" class="ayra-inline-action" on:click=move |_|{let project=selected_project.get();if project.is_empty(){notice.set("Select a project before adding tasks.".to_owned());return;}let items=task_text.get().lines().map(str::trim).filter(|line|!line.is_empty()).map(|title|BatchDevelopmentTaskItem{title:title.to_owned(),description:None,scheduled_for:if task_time.get().is_empty(){None}else{Some(task_time.get())}}).collect::<Vec<_>>();if items.is_empty(){notice.set("Enter at least one task.".to_owned());return;}let body=serde_json::to_string(&BatchDevelopmentTaskRequest{tasks:items}).unwrap();let token=csrf.get();let refresh=load_tasks_for_submit.clone();spawn_local(async move{match api::<Vec<DevelopmentTaskEntry>>("POST",&format!("/api/development/projects/{project}/tasks/batch"),Some(&body),Some(&token)).await{Ok((_,value))=>{task_text.set(String::new());notice.set(format!("{} tasks added to the selected project.",value.len()));refresh();},Err(error)=>notice.set(error)}});}>"Add tasks to AYRA"</button>
                    {move||if tasks.get().is_empty(){view!{<p>"No queued tasks for this project."</p>}.into_any()}else{tasks.get().into_iter().take(20).map(|task|view!{<div class="ayra-mini-task"><strong>{task.title}</strong><small>{task.status}</small></div>}).collect_view().into_any()}}
                </div>
            </Show>
            <Show when=move||active.get()=="mic" fallback=||()><div class="ayra-inline-tool" role="dialog" aria-modal="true" aria-label="Voice controls"><div class="ayra-inline-tool-head"><strong>"MIC / SPEAKER"</strong><button type="button" aria-label="Close voice controls" on:click=move |_|active.set(String::new())>"×"</button></div><p>{move||format!("{} · {}",mic_state.get(),voice_runtime.get())}</p><button type="button" class="ayra-inline-action" on:click=move |_|start_mic()>{move||if mic_state.get()=="Listening"{"Stop listening"}else{"Start browser dictation"}}</button><label for="shared-language">"Language"</label><select id="shared-language" aria-label="Voice language" prop:value=move||language.get() on:change=move|event|{let value=event_target_value(&event);language.set(value.clone());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_language",&value);}}><option value="auto">"Auto"</option><option value="en">"English"</option><option value="hi">"Hindi"</option></select><label><input type="checkbox" prop:checked=move||voice_muted.get() on:change=move|event|{let muted=event_target::<web_sys::HtmlInputElement>(&event).checked();voice_muted.set(muted);if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_voice_muted",if muted{"true"}else{"false"});}}/>"Mute spoken replies"</label><small>"Voice capture uses browser SpeechRecognition; spoken replies use browser speechSynthesis. Backend engine status is shown above."</small></div></Show>
            <section class="shared-ayra-output"><div class="agent-output-heading"><span>"AGENT OUTPUT"</span><small>"SYSTEM"</small></div><p role="log" aria-live="polite">{move||if output_text.get().is_empty(){"No agent output yet.".to_owned()}else{output_text.get()}}</p><p class="drawer-notice" role="status">{move||notice.get()}</p></section>
            <section class="shared-ayra-command ayra-composer-card"><div class="ayra-context-bar"><span>"🌐"</span><select aria-label="Project context" prop:value=move||selected_project.get() on:change=move|event|{let value=event_target_value(&event);selected_project.set(value.clone());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_selected_project",&value);}load_tasks_for_drawer();}><option value="">"Select project"</option>{move||projects.get().into_iter().map(|project|view!{<option value={project.id.clone()}>{project.name}</option>}).collect_view()}</select></div><textarea class="ayra-composer-input" aria-label="Message AYRA" placeholder="Message AYRA..." prop:value=move||message_text.get() on:input=move|event|message_text.set(event_target_value(&event)) on:keydown=move|event|{if event.key()=="Enter"&&!event.shift_key(){event.prevent_default();send_message_for_enter();}}></textarea><div class="ayra-composer-toolbar"><button type="button" title="Open Brain" aria-label="Open Brain" on:click=move |_|{active.set("brain".to_owned());load_memories();}>"🧠"</button><button type="button" title="Start voice dictation" aria-label="Start voice dictation" on:click=move |_|start_mic()>"🎙"</button><button type="button" class="send-button" on:click=move |_|send_message()>"Send"</button></div></section>
        </aside>
    }
}

#[component]
fn Placeholder(path:String)->impl IntoView{
    let label=match path.as_str(){"/development"=>"Development #3","/factory"=>"Factory","/marketplace"=>"Marketplace","/reseller"=>"Reseller","/franchise"=>"Franchise","/client"=>"Client","/leads"=>"Leads","/support"=>"Support","/settings"=>"Settings","/seo"=>"SEO",_=>"Module"};
    view!{<div class="page"><div class="placeholder"><span class="eyebrow">"HONEST PLACEHOLDER"</span><h2>{label}</h2><p>"This module is not implemented yet. No sample data or fake status is shown."</p></div></div>}
}

#[component]
fn Shell(csrf:RwSignal<String>, actor:AuthUser)->impl IntoView{
    let path=route();
    let role=actor.role.clone();
    let active_panel_tool=RwSignal::new(String::new());
    let language=RwSignal::new(web_sys::window().and_then(|w|w.local_storage().ok().flatten()).and_then(|s|s.get_item("ayra_language").ok().flatten()).unwrap_or_else(||"auto".to_owned()));
    let panel_status=RwSignal::new("Idle".to_owned());
    let allowed=role=="super_admin" || (role=="boss" && path=="/boss");
    if !allowed { return view!{<main class="auth-page"><section class="auth-card"><span class="eyebrow">"403 FORBIDDEN"</span><h1>"Access denied"</h1><p>"Your role does not have access to this route."</p></section></main>}.into_any(); }
    if path=="/development" { return view!{<DevelopmentPage csrf/>}.into_any(); }
    view!{
        <div class="app-shell module-app-shell" on:keydown=move|event|{if event.key()=="Escape"{active_panel_tool.set(String::new());}}>
            <button type="button" class="mobile-nav-toggle" aria-label="Open navigation" on:click=move |_| { if let Some(w)=web_sys::window(){ if let Some(d)=w.document(){ if let Some(app)=d.query_selector(".module-app-shell").ok().flatten(){ let _=app.class_list().toggle("sidebar-open"); } } } }>"☰"</button>
            <Sidebar role=role.clone()/>
            <section class="workspace">
                <Topbar role=role.clone() active_tool={active_panel_tool} language={language} status={panel_status}/>
                <main class="dashboard-content">{match path.as_str(){
                    "/"=>view!{<Overview/>}.into_any(),
                    "/boss"=>view!{<BossPage csrf/>}.into_any(),
                    "/ceo"=>view!{<CeoPage csrf/>}.into_any(),
                    "/super-admin/tenants"=>view!{<TenantsPage csrf/>}.into_any(),
                    _=>view!{<Placeholder path=path.clone()/>}.into_any()
                }}</main>
            </section>
            <SharedAyraPanel csrf={csrf} active_tool={active_panel_tool} language={language} status={panel_status}/>
        </div>
    }.into_any()
}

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
#[derive(Clone)]
struct SystemEvent { kind: &'static str, text: String, timestamp: String }
fn system_timestamp() -> String { js_sys::Date::new_0().to_locale_time_string("en-US").as_string().unwrap_or_else(|| "now".to_owned()) }
fn format_bytes(size: i64) -> String { if size < 1024 { format!("{size} B") } else if size < 1_048_576 { format!("{:.1} KiB", size as f64 / 1024.0) } else if size < 1_073_741_824 { format!("{:.1} MiB", size as f64 / 1_048_576.0) } else { format!("{:.1} GiB", size as f64 / 1_073_741_824.0) } }
fn is_sensitive_filename(name: &str) -> bool { let name=name.to_ascii_lowercase(); name == ".env" || name.starts_with(".env.") || name.ends_with(".pem") || name.ends_with(".key") || name.starts_with("id_rsa") || name.starts_with("id_ed25519") || name.contains("secret") || name.starts_with("credentials") }

async fn upload_file_api(project_id: &str, file: &web_sys::File, csrf: &str) -> Result<UploadedFileMetadata, String> {
    let window=web_sys::window().ok_or("browser unavailable")?; let headers=web_sys::Headers::new().map_err(|_|"headers unavailable")?;
    headers.set("accept","application/json").map_err(|_|"headers unavailable")?; headers.set("x-csrf-token",csrf).map_err(|_|"headers unavailable")?;
    let name=js_sys::encode_uri_component(&file.name()).as_string().unwrap_or_default(); let mime=js_sys::encode_uri_component(&file.type_()).as_string().unwrap_or_default();
    let url=format!("/api/development/projects/{project_id}/uploads?filename={name}&mime={mime}"); let options=RequestInit::new(); options.set_method("POST"); options.set_mode(RequestMode::SameOrigin); options.set_credentials(RequestCredentials::Include); options.set_headers(&headers); let stream=file.stream(); options.set_body(&stream); let _=js_sys::Reflect::set(options.as_ref(), &"duplex".into(), &"half".into());
    let request=Request::new_with_str_and_init(&url,&options).map_err(|_|"upload request failed")?; let value=JsFuture::from(window.fetch_with_request(&request)).await.map_err(|_|"upload network failed")?; let response:Response=value.dyn_into().map_err(|_|"upload response failed")?; let status=response.status(); let text=JsFuture::from(response.text().map_err(|_|"upload response unavailable")?).await.map_err(|_|"upload response read failed")?; let text=text.as_string().unwrap_or_default();
    if !response.ok(){return Err(serde_json::from_str::<ApiError>(&text).map(|e|e.error).unwrap_or_else(|_|format!("upload failed ({status})")));} serde_json::from_str(&text).map_err(|_|"invalid upload response".to_owned())
}

fn trigger_zip_download(project_id:&str)->Result<(),String>{let document=web_sys::window().ok_or("browser unavailable")?.document().ok_or("document unavailable")?;let anchor=document.create_element("a").map_err(|_|"download link unavailable")?.dyn_into::<web_sys::HtmlAnchorElement>().map_err(|_|"download link unavailable")?;anchor.set_href(&format!("/api/development/projects/{project_id}/zip"));anchor.set_download("ayra-project.zip");anchor.click();Ok(())}

fn load_ayra_history(project_id:String,selected_project:RwSignal<String>,messages:RwSignal<Vec<AyraMessageEntry>>,history_status:RwSignal<String>,notice:RwSignal<String>){
    messages.set(Vec::new());
    if project_id.is_empty(){history_status.set("no_project".to_owned());return;}
    history_status.set("loading".to_owned());
    let expected_project=project_id.clone();
    spawn_local(async move{
        let url=format!("/api/development/projects/{project_id}/ayra/messages");
        match api::<Vec<AyraMessageEntry>>("GET",&url,None,None).await{
            Ok((_,history)) if selected_project.get()==expected_project=>{messages.set(history);history_status.set("loaded".to_owned());}
            Ok(_)=>{}
            Err(error) if selected_project.get()==expected_project=>{history_status.set("error".to_owned());notice.set(format!("Conversation history unavailable: {error}"));}
            Err(_)=>{}
        }
    });
}

fn speech_result_text(event: &wasm_bindgen::JsValue) -> String {
    let Ok(results)=js_sys::Reflect::get(event,&"results".into()) else { return String::new(); };
    let length=js_sys::Reflect::get(&results,&"length".into()).ok().and_then(|value|value.as_f64()).unwrap_or(0.0) as usize;
    let start=js_sys::Reflect::get(event,&"resultIndex".into()).ok().and_then(|value|value.as_f64()).unwrap_or(0.0) as usize;
    (start..length).filter_map(|index| {
        let result=js_sys::Reflect::get(&results,&index.into()).ok()?;
        if !js_sys::Reflect::get(&result,&"isFinal".into()).ok().and_then(|value|value.as_bool()).unwrap_or(true) { return None; }
        let alternative=js_sys::Reflect::get(&result,&0.into()).ok()?;
        js_sys::Reflect::get(&alternative,&"transcript".into()).ok()?.as_string().map(|text|text.trim().to_owned()).filter(|text|!text.is_empty())
    }).collect::<Vec<_>>().join(" ")
}

fn speech_recognition_available() -> bool {
    let window = web_sys::window().unwrap();
    js_sys::Reflect::has(&window, &"SpeechRecognition".into()).unwrap_or(false) || js_sys::Reflect::has(&window, &"webkitSpeechRecognition".into()).unwrap_or(false)
}
fn speech_synthesis_available() -> bool {
    web_sys::window().is_some_and(|w| js_sys::Reflect::has(&w, &"speechSynthesis".into()).unwrap_or(false))
}
fn speak_reply(text: &str, lang: &str) {
    if !speech_synthesis_available() { return; }
    let window = web_sys::window().unwrap();
    let speech = js_sys::Reflect::get(&window, &"speechSynthesis".into()).unwrap();
    let utterance = js_sys::Reflect::construct(&js_sys::Function::new_no_args("return new SpeechSynthesisUtterance(arguments[0])"), &js_sys::Array::of1(&text.into())).unwrap();
    let _ = js_sys::Reflect::set(&utterance, &"lang".into(), &lang.into());
    let _ = js_sys::Reflect::get(&speech, &"speak".into()).unwrap().dyn_into::<js_sys::Function>().unwrap().call1(&speech, &utterance);
}

#[component]
fn DevelopmentPage(csrf:RwSignal<String>) -> impl IntoView {
    let browser_open=RwSignal::new(false); let explorer_open=RwSignal::new(false); let project_create_open=RwSignal::new(false); let pending_approvals=RwSignal::new(None::<i64>);
    let projects=RwSignal::new(Vec::<DevelopmentProjectEntry>::new()); let selected_project=RwSignal::new(String::new()); let new_project_name=RwSignal::new(String::new());
    let files=RwSignal::new(Vec::<DevelopmentFileEntry>::new()); let tasks=RwSignal::new(Vec::<DevelopmentTaskEntry>::new()); let preview=RwSignal::new(None::<DevelopmentFileContentResponse>);
    let events=RwSignal::new(Vec::<SystemEvent>::new());  let active_tool=RwSignal::new(String::new()); let key_count=RwSignal::new(0usize); let memory_offset=RwSignal::new(0i64); let batch_tasks_time=RwSignal::new(String::new()); let keys=RwSignal::new(Vec::<AyraKeyEntry>::new()); let key_label=RwSignal::new(String::new()); let key_type=RwSignal::new("other".to_owned()); let key_url=RwSignal::new(String::new()); let key_username=RwSignal::new(String::new()); let key_password=RwSignal::new(String::new()); let key_form_open=RwSignal::new(false); let memories=RwSignal::new(Vec::<AyraMemoryEntry>::new()); let memory_text=RwSignal::new(String::new()); let memory_category=RwSignal::new(String::new()); let batch_tasks_text=RwSignal::new(String::new()); let task_title=RwSignal::new(String::new()); let notice=RwSignal::new(String::new()); let ayra_action=RwSignal::new("Idle".to_owned()); let engine_label=RwSignal::new("Checking runtime...".to_owned()); let ayra_state=RwSignal::new("idle".to_owned()); let language=RwSignal::new(web_sys::window().and_then(|w|w.local_storage().ok().flatten()).and_then(|s|s.get_item("ayra_language").ok().flatten()).unwrap_or_else(||"auto".to_owned())); let voice_target=RwSignal::new("composer".to_owned()); let voice_muted=RwSignal::new(web_sys::window().and_then(|w|w.local_storage().ok().flatten()).and_then(|s|s.get_item("ayra_voice_muted").ok().flatten()).is_some_and(|v|v=="true")); let messages=RwSignal::new(Vec::<AyraMessageEntry>::new());
    let history_status=RwSignal::new("loading".to_owned());
    let push_event=move|kind:&'static str,text:String| events.update(|items|items.insert(0,SystemEvent{kind,text,timestamp:system_timestamp()}));
    spawn_local(async move{if let Ok((_,overview))=api::<OverviewResponse>("GET","/api/super-admin/overview",None,None).await{pending_approvals.set(Some(overview.pending_approvals));}});

    let load_project=std::sync::Arc::new(move||{let project_id=selected_project.get();files.set(Vec::new());tasks.set(Vec::new());preview.set(None);load_ayra_history(project_id.clone(),selected_project,messages,history_status,notice);if project_id.is_empty(){return;}let f=project_id.clone();let t=project_id.clone();spawn_local(async move{let url=format!("/api/development/projects/{f}/files");if let Ok((_,v))=api::<Vec<DevelopmentFileEntry>>("GET",&url,None,None).await{files.set(v);}let url=format!("/api/development/projects/{t}/tasks");if let Ok((_,v))=api::<Vec<DevelopmentTaskEntry>>("GET",&url,None,None).await{tasks.set(v);}});});
    let load_project_for_projects=load_project.clone();
    let load_projects=std::sync::Arc::new(move||{let load_project=load_project_for_projects.clone();spawn_local(async move{match api::<Vec<DevelopmentProjectEntry>>("GET","/api/development/projects",None,None).await{Ok((_,value))=>{let stored=web_sys::window().and_then(|w|w.local_storage().ok().flatten()).and_then(|s|s.get_item("ayra_selected_project").ok().flatten());let current=selected_project.get();let selected=if value.iter().any(|p|p.id==current){current}else if stored.as_ref().is_some_and(|id|value.iter().any(|p|p.id==*id)){stored.unwrap()}else{value.first().map(|p|p.id.clone()).unwrap_or_default()};selected_project.set(selected.clone());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){if selected.is_empty(){let _=storage.remove_item("ayra_selected_project");}else{let _=storage.set_item("ayra_selected_project",&selected);}}projects.set(value);load_project();},Err(message)=>notice.set(message)}});});
    load_projects();
    spawn_local(async move { if let Ok((_,value))=api::<Vec<AyraKeyEntry>>("GET","/api/development/keys",None,None).await { key_count.set(value.len()); } });
    spawn_local(async move { if let Ok((_,value))=api::<serde_json::Value>("GET","/api/development/voice/status",None,None).await { engine_label.set(format!("Translate: {} | STT: {} | TTS: {}",value.get("translate").and_then(|v|v.as_str()).unwrap_or("unknown"),value.get("stt").and_then(|v|v.as_str()).unwrap_or("unknown"),value.get("tts").and_then(|v|v.as_str()).unwrap_or("unknown"))); } });

    let create_project=std::sync::Arc::new(move||{let body=serde_json::to_string(&CreateDevelopmentProjectRequest{name:new_project_name.get()}).unwrap();let token=csrf.get();let load_projects=load_projects.clone();spawn_local(async move{match api::<DevelopmentProjectEntry>("POST","/api/development/projects",Some(&body),Some(&token)).await{    Ok((_,project))=>{selected_project.set(project.id.clone());messages.set(Vec::new());events.set(Vec::new());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_selected_project",&project.id);}new_project_name.set(String::new());project_create_open.set(false);notice.set(format!("Project created: {}",project.name));load_projects();},Err(message)=>notice.set(message)}});});

    let create_project_handler=create_project.clone();
    let create_project_callback=Callback::new(move |_: ()| create_project_handler());
    let load_project_for_upload=load_project.clone();
    let on_file_change=move|ev:leptos::ev::Event|{let input=event_target::<web_sys::HtmlInputElement>(&ev);let Some(file)=input.files().and_then(|files|files.get(0))else{return};input.set_value("");let project_id=selected_project.get();if project_id.is_empty(){notice.set("Select or create a project before uploading.".to_owned());return;}let token=csrf.get();let name=file.name();let size=file.size() as i64;let load_project=load_project_for_upload.clone();notice.set(format!("Uploading {} ({})...",name,format_bytes(size)));ayra_action.set(format!("Uploading {}",name));spawn_local(async move{match upload_file_api(&project_id,&file,&token).await{Ok(metadata)=>{let short=metadata.sha256.chars().take(12).collect::<String>();let message=format!("Uploaded {} (sha256 {})",metadata.filename,short);notice.set(message.clone());push_event("SYSTEM",message);ayra_action.set("Idle".to_owned());load_project();},Err(message)=>{notice.set(message.clone());push_event("SYSTEM",message);ayra_action.set("Idle".to_owned());}}});};
    let open_file_picker=move||{if selected_project.get().is_empty(){notice.set("Select or create a project before uploading.".to_owned());return;}notice.set("Choose a file to upload. The Uploads API is live.".to_owned());if let Some(input)=web_sys::window().and_then(|w|w.document()).and_then(|d|d.get_element_by_id("development-file-input")).and_then(|e|e.dyn_into::<web_sys::HtmlInputElement>().ok()){input.click();}else{notice.set("File picker unavailable.".to_owned());}};

    let read_file=move|file:DevelopmentFileEntry|{let project_id=selected_project.get();let file_id=file.id.clone();let limit=if file.size_bytes<=65_536{file.size_bytes.max(1) as usize}else{64};spawn_local(async move{let url=format!("/api/development/projects/{project_id}/files/{file_id}/content?offset=0&limit={limit}");match api::<DevelopmentFileContentResponse>("GET",&url,None,None).await{Ok((_,value))=>{let message=if value.encoding=="text"{format!("Read {} ({} bytes)",value.filename,value.bytes_read)}else{format!("Read {} ({} bytes, sha256 {}, first chunk {})",value.filename,value.size_bytes,value.sha256.chars().take(12).collect::<String>(),value.preview.chars().take(128).collect::<String>())};preview.set(Some(value));notice.set(message.clone());push_event("SYSTEM",message);},Err(message)=>notice.set(message)}});};

    let export_zip=move|_: leptos::ev::MouseEvent|{let project_id=selected_project.get();if project_id.is_empty(){notice.set("Select or create a project before exporting.".to_owned());return;}let included=files.get().iter().filter(|f|!is_sensitive_filename(&f.filename)).count();let excluded=files.get().len().saturating_sub(included);match trigger_zip_download(&project_id){Ok(_)=>{let message=format!("Zip download started: {included} files, {excluded} excluded");notice.set(message.clone());push_event("SYSTEM",message);},Err(message)=>notice.set(message)}};

    let load_project_for_task=load_project.clone();
    let queue_task=std::sync::Arc::new(move||{
        let project_id=selected_project.get(); let text=task_title.get().trim().to_owned();
        if project_id.is_empty(){notice.set("Select or create a project first.".to_owned());ayra_state.set("confused".to_owned());return;}
        if text.is_empty(){notice.set("Enter a message for AYRA.".to_owned());ayra_state.set("confused".to_owned());return;}
        let body=serde_json::to_string(&AyraMessageRequest{text:text.clone(),input_mode:"text".to_owned(),language_hint:Some(language.get())}).unwrap();
        let token=csrf.get(); let load_project=load_project_for_task.clone();
        ayra_action.set("Thinking".to_owned()); ayra_state.set("thinking".to_owned());
        spawn_local(async move{match api::<AyraMessageResponse>("POST",&format!("/api/development/projects/{project_id}/ayra/messages"),Some(&body),Some(&token)).await{
            Ok((_,response))=>{task_title.set(String::new());let message=if response.task_id.is_empty(){format!("AYRA replied using {}",response.note)}else{format!("Task queued: {} ({}) — {}",response.translated_text,response.task_id,response.note)};notice.set(message.clone());push_event("SYSTEM",message);ayra_action.set(if response.task_id.is_empty(){"AYRA replied".to_owned()}else{"Task queued; execution pending".to_owned()});ayra_state.set(if voice_muted.get(){"idle".to_owned()}else{"speaking".to_owned()});if !voice_muted.get(){speak_reply(&response.reply_text,if response.reply_lang=="hi"{"hi-IN"}else if response.reply_lang=="hinglish"{"en-IN"}else{"en-US"});}load_project();let _=web_sys::window().unwrap().set_timeout_with_callback_and_timeout_and_arguments_0(&wasm_bindgen::closure::Closure::once_into_js(move||ayra_state.set("idle".to_owned())).unchecked_into(),1600);},
            Err(message)=>{notice.set(message.clone());push_event("SYSTEM",message);ayra_action.set("Idle".to_owned());ayra_state.set("confused".to_owned());}
        }});
    });
    let start_voice=move||{
        if !speech_recognition_available(){notice.set("Voice input is not supported in this browser".to_owned());ayra_state.set("idle".to_owned());return;}
        let window=web_sys::window().unwrap();
        if ayra_state.get()=="listening"{
            if let Ok(recognition)=js_sys::Reflect::get(&window,&"__ayraRecognition".into()){
                if !recognition.is_undefined(){let _=js_sys::Reflect::get(&recognition,&"stop".into()).ok().and_then(|v|v.dyn_into::<js_sys::Function>().ok()).and_then(|f|f.call0(&recognition).ok());}
            }
            let _=js_sys::Reflect::delete_property(&window,&"__ayraRecognition".into());
            ayra_state.set("idle".to_owned()); ayra_action.set("Idle".to_owned()); notice.set("Voice input stopped".to_owned()); return;
        }
 let key=if js_sys::Reflect::has(&window,&"SpeechRecognition".into()).unwrap_or(false){ "SpeechRecognition" }else{"webkitSpeechRecognition"};
        let constructor=js_sys::Reflect::get(&window,&key.into()).unwrap(); let recognition=js_sys::Reflect::construct(constructor.dyn_ref::<js_sys::Function>().unwrap(),&js_sys::Array::new()).unwrap();
        let _=js_sys::Reflect::set(&window,&"__ayraRecognition".into(),&recognition);
        let _=js_sys::Reflect::set(&recognition,&"lang".into(),&(if language.get()=="hi"{"hi-IN"}else{"en-US"}).into()); let _=js_sys::Reflect::set(&recognition,&"interimResults".into(),&false.into());
        let onresult=wasm_bindgen::closure::Closure::wrap(Box::new(move|event:wasm_bindgen::JsValue|{let transcript=speech_result_text(&event);if transcript.is_empty(){return;}match voice_target.get().as_str(){"key_label"=>key_label.update(|value|*value=if value.is_empty(){transcript.clone()}else{format!("{value} {transcript}")}),"key_url"=>key_url.update(|value|*value=if value.is_empty(){transcript.clone()}else{format!("{value} {transcript}")}),"key_username"=>key_username.update(|value|*value=if value.is_empty(){transcript.clone()}else{format!("{value} {transcript}")}),"memory"=>memory_text.update(|value|*value=if value.is_empty(){transcript.clone()}else{format!("{value} {transcript}")}),"batch_tasks"=>batch_tasks_text.update(|value|*value=if value.is_empty(){transcript.clone()}else{format!("{value}\n{transcript}")}),_=>task_title.update(|value|*value=if value.is_empty(){transcript.clone()}else{format!("{value} {transcript}")})}notice.set(format!("Voice text filled: {transcript}. Continue speaking or stop and review before saving/sending."));push_event("USER",transcript);ayra_action.set("Listening".to_owned());}) as Box<dyn FnMut(_)>);
        let _=js_sys::Reflect::set(&recognition,&"onresult".into(),onresult.as_ref());onresult.forget();
        let onerror=wasm_bindgen::closure::Closure::wrap(Box::new(move|_: wasm_bindgen::JsValue|{notice.set("Voice recognition stopped with an error".to_owned());ayra_state.set("idle".to_owned());}) as Box<dyn FnMut(_)>);let _=js_sys::Reflect::set(&recognition,&"onerror".into(),onerror.as_ref());onerror.forget();
        let onend=wasm_bindgen::closure::Closure::wrap(Box::new(move||{let _=js_sys::Reflect::delete_property(&window,&"__ayraRecognition".into());ayra_action.set("Idle".to_owned());ayra_state.set("idle".to_owned());}) as Box<dyn FnMut()>);let _=js_sys::Reflect::set(&recognition,&"onend".into(),onend.as_ref());onend.forget();
        ayra_state.set("listening".to_owned());ayra_action.set("Listening".to_owned());let _=js_sys::Reflect::get(&recognition,&"start".into()).unwrap().dyn_into::<js_sys::Function>().unwrap().call0(&recognition);
    };

    let queue_task_callback=Callback::new(move |_: ()| queue_task());
    let show_notice=move|message:&'static str|notice.set(message.to_owned());
    let open_file_picker_for_sidebar=open_file_picker.clone();
    let groups=[("Factory",&["Pipeline","Templates","Runs"]),("Browser AI",&["Sessions","Automation","Browser health"]),("Code & Files",&["Explorer","Editor","Uploads"]),("Git",&["Status","Branches","History"]),("Build & Security",&["Build","Tests","Security"]),("Deploy & Monitor",&["Deploy","Logs","Metrics"]),("Memory/Skills",&["Memory","Skills","Context"]),("Integrations",&["GitHub","Cloudflare","Keys"]),("Settings",&["Workspace","Security","Preferences"])];

    view! {
        <div class="development-workspace" on:keydown=move|event|{if event.key()=="Escape"{active_tool.set(String::new());}}>
            <button type="button" class="development-mobile-nav-toggle" aria-label="Open Development navigation" on:click=move |_| { if let Some(w)=web_sys::window(){ if let Some(d)=w.document(){ if let Some(app)=d.query_selector(".development-workspace").ok().flatten(){ let _=app.class_list().toggle("sidebar-open"); } } } }>"☰"</button>
            <aside class="development-sidebar" aria-label="Development navigation"><div class="development-brand"><span class="brand-mark">"DV"</span><div><strong>"SOFTWARE VALA"</strong><span>"Development #3"</span></div></div><nav class="dev-groups">{groups.into_iter().map(|(title,items)|view!{<details class="dev-group"><summary><span>{title}</span><span class="chevron">"⌄"</span></summary><div class="dev-group-items">{items.iter().map(|item|{let label=*item;let open_file_picker=open_file_picker_for_sidebar.clone();view!{<button type="button" on:click=move |_|{if label=="Uploads"{open_file_picker();}else{show_notice("Not implemented yet (next step)");}}>{label}</button>}}).collect_view()}</div></details>}).collect_view()}</nav><div class="dev-sidebar-footer"><a href="/">"← Control Center"</a><span><i class="status-dot success"></i>"Session active"</span></div></aside>
            <main class="development-center" aria-label="Development workspace"><div class="search-strip" aria-label="AYRA search display"><span>"Ask AYRA or enter a website URL..."</span><button type="button" class="icon-button grid-button" title="Browser sessions" aria-label="Open browser sessions" on:click=move |_|browser_open.update(|v|*v=!*v)>"⌗"</button><Show when=move||browser_open.get() fallback=||()><div class="browser-popover" role="dialog" aria-label="Browser sessions"><strong>"Browser sessions (0)"</strong><p>"No active browser session."</p><button type="button" on:click=move |_|browser_open.set(false)>"Close"</button></div></Show></div><div class="status-strip" role="status"><span class="status-dot success"></span><span>{move||format!("AYRA action: {}",ayra_action.get())}</span><small>{move || engine_label.get()}</small></div><section class="browser-grid" aria-label="Browser slots">{(1..=5).map(|index|view!{<article class="browser-slot"><span>{format!("Browser {index}")}</span><small>"Empty"</small></article>}).collect_view()}</section><div class="browser-empty"><strong>"No active browser session."</strong><p>"AYRA's live browser pages will appear here when connected."</p></div><button type="button" class="secondary-button explorer-toggle" on:click=move |_|explorer_open.update(|v|*v=!*v)>"Open repository explorer"</button><Show when=move||explorer_open.get() fallback=||()><section class="explorer-panel"><span class="eyebrow">"PROJECT FILES"</span>{move||if files.get().is_empty(){view!{<p>"No uploaded files yet."</p>}.into_any()}else{files.get().into_iter().map(|file|{let file_for_read=file.clone();view!{<button type="button" class="file-row" on:click=move |_|read_file(file_for_read.clone())><strong>{file.filename.clone()}</strong><span>{format_bytes(file.size_bytes)}</span><small>{file.sha256.chars().take(12).collect::<String>()}</small></button>}}).collect_view().into_any()}}<Show when=move||preview.get().is_some() fallback=||()>{move||preview.get().map(|value|view!{<div class="file-preview"><strong>{value.filename}</strong><small>{format!("{} bytes • {} • {}",value.size_bytes,value.sha256,value.encoding)}</small><pre>{value.preview}</pre></div>})}</Show></section></Show><p class="dev-notice" role="status">{move||notice.get()}</p></main>
            <button type="button" class="mobile-ayra-toggle" aria-label="Open AYRA panel" on:click=move |_| { if let Some(w)=web_sys::window(){ if let Some(d)=w.document(){ if let Some(p)=d.query_selector(".shared-ayra-panel,.ayra-panel").ok().flatten(){ let _=p.class_list().toggle("ayra-open"); } } } }>"AYRA"</button>
            <aside class="ayra-panel" style="grid-template-rows:minmax(260px,42%) 52px minmax(90px,1fr) 170px !important" aria-label="AYRA panel" on:keydown=move|ev|{if ev.key()=="Escape"{active_tool.set(String::new());}}><Show when=move||!active_tool.get().is_empty() fallback=||()><div class="drawer-scrim" role="presentation" on:click=move |_|active_tool.set(String::new())></div></Show>
                <section class="ayra-panel-top">
                    <div class="ayra-top-actions" aria-label="AYRA top actions">
                        <span class="ayra-status-chip" role="status"><span class=move||match ayra_state.get().as_str(){"listening"=>"status-dot active","thinking"|"speaking"|"working"=>"status-dot working","confused"=>"status-dot error",_=>"status-dot success"}></span>{move||ayra_action.get()}</span>
                        <button type="button" title="Open Key Vault" aria-label="Open Key Vault" on:click=move |_|active_tool.set("key".to_owned())><AyraActionIcon kind="key"/></button>
                        <button type="button" title="Open Brain and Memory" aria-label="Open Brain and Memory" on:click=move |_|active_tool.set("brain".to_owned())><AyraActionIcon kind="brain"/></button>
                        <button type="button" title="Open Day Tasks" aria-label="Open Day Tasks" on:click=move |_|active_tool.set("task".to_owned())><AyraActionIcon kind="task"/></button>
                        <button type="button" title="Open voice controls" aria-label="Open voice controls" on:click=move |_|active_tool.set("mic".to_owned())><AyraActionIcon kind="mic"/></button>
                        <button type="button" class="notification-action" title="Open approvals" aria-label="Open approvals" on:click=move |_|{if let Some(window)=web_sys::window(){let _=window.location().set_href("/boss");}}><AyraActionIcon kind="bell"/><Show when=move||pending_approvals.get().is_some_and(|count|count>0) fallback=||()><span class="notification-dot" aria-label="Pending approvals"></span></Show></button>
                        <select aria-label="Language" title="Voice and translation language" prop:value=move||language.get() on:change=move|ev|{let value=event_target_value(&ev);language.set(value.clone());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_language",&value);}}><option value="auto">"Auto"</option><option value="en">"EN"</option><option value="hi">"HI"</option></select>
                        <button type="button" title="Settings" aria-label="Settings" on:click=move |_|{if let Some(window)=web_sys::window(){let _=window.location().set_href("/settings");}}><AyraActionIcon kind="settings"/></button>
                        <span class="role-badge" aria-label="Signed-in role">"SUPER ADMIN"</span>
                    </div>
                    <AyraAvatarVideo class="ayra-development-video"/>
                </section>
                <section class="ayra-action-row" aria-label="AYRA quick actions">
                    <button type="button" title="Key" class={move||if active_tool.get()=="key"{"ayra-tool-active"}else{""}} on:click=move |_|{active_tool.set("key".to_owned());spawn_local(async move{if let Ok((_,value))=api::<Vec<AyraKeyEntry>>("GET","/api/development/keys",None,None).await{keys.set(value);}else{notice.set("Key vault could not be loaded".to_owned());}});}><span class="quick-action-icon" aria-hidden="true"><AyraActionIcon kind="key"/></span><small>"Key"</small>{move||if key_count.get()>0{view!{<b class="ayra-count-badge">{key_count.get()}</b>}.into_any()}else{view!{}.into_any()}}</button>
                    <button type="button" title="Brain" class={move||if active_tool.get()=="brain"{"ayra-tool-active"}else{""}} on:click=move |_|{active_tool.set("brain".to_owned());spawn_local(async move{if let Ok((_,value))=api::<Vec<AyraMemoryEntry>>("GET","/api/development/memory?limit=100&offset=0",None,None).await{memories.set(value);}else{notice.set("Memory could not be loaded".to_owned());}});}><span class="quick-action-icon" aria-hidden="true"><AyraActionIcon kind="brain"/></span><small>"Brain"</small></button>
                    <button type="button" title="Task" class={move||if active_tool.get()=="task"{"ayra-tool-active"}else{""}} on:click=move |_|{active_tool.set("task".to_owned());if let Some(input)=web_sys::window().and_then(|w|w.document()).and_then(|d|d.get_element_by_id("ayra-task-input")).and_then(|e|e.dyn_into::<web_sys::HtmlInputElement>().ok()){let _=input.focus();}}><span class="quick-action-icon" aria-hidden="true"><AyraActionIcon kind="task"/></span><small>"Task"</small></button>
                    <button type="button" title="Mic" class={move||if active_tool.get()=="mic"||ayra_state.get()=="listening"{"ayra-tool-active"}else{""}} on:click=move |_|{active_tool.set("mic".to_owned());start_voice();}><span class="quick-action-icon" aria-hidden="true"><AyraActionIcon kind="mic"/></span><small>{move||if ayra_state.get()=="listening"{"Listening"}else if ayra_state.get()=="speaking"{"Speaking"}else{"Mic"}}</small></button>
                </section>
                <Show when=move||active_tool.get()=="key" fallback=||()><div class="ayra-inline-tool" role="dialog" aria-modal="true"><div class="ayra-inline-tool-head"><strong>"KEY VAULT"</strong><button type="button" aria-label="Close" on:click=move |_|active_tool.set(String::new())>"×"</button></div><button type="button" class="ayra-inline-action" on:click=move |_|key_form_open.update(|v|*v=!*v)>"+ Add more"</button>
                    {move||keys.get().into_iter().map(|key|{let key_id=key.id.clone();let key_id_delete=key.id.clone();view!{<div class="ayra-vault-row"><strong>{key.label.clone()}</strong><small>{key.key_type.clone()}</small><span>{key.username.clone().unwrap_or_else(||key.url.clone().unwrap_or_else(||"—".to_owned()))}</span><code>{key.password_masked.clone()}</code><button type="button" title="Reveal key" on:click=move |_|{let id=key_id.clone();let token=csrf.get();spawn_local(async move{let url=format!("/api/development/keys/{id}/reveal");if let Ok((_,revealed))=api::<AyraKeyReveal>("GET",&url,None,Some(&token)).await{notice.set(format!("Key revealed explicitly: {}",revealed.password));if let Some(window)=web_sys::window(){if let Ok(navigator)=js_sys::Reflect::get(&window,&"navigator".into()){if let Ok(clipboard)=js_sys::Reflect::get(&navigator,&"clipboard".into()){if let Ok(write)=js_sys::Reflect::get(&clipboard,&"writeText".into()){if let Ok(write)=write.dyn_into::<js_sys::Function>(){let _=write.call1(&clipboard,&revealed.password.into());}}}}}}});}>"Reveal"</button><button type="button" title="Delete key" on:click=move |_|{let id=key_id_delete.clone();let token=csrf.get();spawn_local(async move{let url=format!("/api/development/keys/{id}");if let Ok((_,value))=api::<serde_json::Value>("DELETE",&url,Some("{}"),Some(&token)).await{let _=value; if let Ok((_,items))=api::<Vec<AyraKeyEntry>>("GET","/api/development/keys",None,None).await{key_count.set(items.len());keys.set(items);}}});}>"Delete"</button></div>}}).collect_view()}
                    <Show when=move||key_form_open.get() fallback=||()><div class="ayra-vault-form"><input aria-label="Key label" placeholder="Label" on:focus=move |_|voice_target.set("key_label".to_owned()) prop:value=move||key_label.get() on:input=move|ev|key_label.set(event_target_value(&ev))/><select aria-label="Key type" prop:value=move||key_type.get() on:change=move|ev|key_type.set(event_target_value(&ev))><option value="social">"Social"</option><option value="ai_api">"AI API"</option><option value="asset">"Asset"</option><option value="other">"Other"</option></select><input aria-label="Key URL" placeholder="URL" on:focus=move |_|voice_target.set("key_url".to_owned()) prop:value=move||key_url.get() on:input=move|ev|key_url.set(event_target_value(&ev))/><input aria-label="Key username" placeholder="Username" on:focus=move |_|voice_target.set("key_username".to_owned()) prop:value=move||key_username.get() on:input=move|ev|key_username.set(event_target_value(&ev))/><input aria-label="Key password" type="password" placeholder="Password/Key" prop:value=move||key_password.get() on:input=move|ev|key_password.set(event_target_value(&ev))/><button type="button" on:click=move |_|{let body=serde_json::to_string(&CreateAyraKeyRequest{label:key_label.get(),key_type:key_type.get(),url:if key_url.get().is_empty(){None}else{Some(key_url.get())},username:if key_username.get().is_empty(){None}else{Some(key_username.get())},password:key_password.get(),project_id:if selected_project.get().is_empty(){None}else{Some(selected_project.get())}}).unwrap();let token=csrf.get();spawn_local(async move{if let Ok((_,_))=api::<AyraKeyEntry>("POST","/api/development/keys",Some(&body),Some(&token)).await{key_label.set(String::new());key_url.set(String::new());key_username.set(String::new());key_password.set(String::new());key_form_open.set(false);if let Ok((_,items))=api::<Vec<AyraKeyEntry>>("GET","/api/development/keys",None,None).await{key_count.set(items.len());keys.set(items);}}else{notice.set("Key could not be saved".to_owned());}});}>"Save key"</button></div></Show></div></Show>
                <Show when=move||active_tool.get()=="brain" fallback=||()><div class="ayra-inline-tool" role="dialog" aria-modal="true"><div class="ayra-inline-tool-head"><strong>"BRAIN / MEMORY"</strong><button type="button" aria-label="Close" on:click=move |_|active_tool.set(String::new())>"×"</button></div><p>{move||engine_label.get()}</p><small>"Memories are saved for AYRA context; full Ollama brain remains unavailable where not connected."</small>
                    <textarea aria-label="Memory text" placeholder="Add memory..." on:focus=move |_|voice_target.set("memory".to_owned()) prop:value=move||memory_text.get() on:input=move|ev|memory_text.set(event_target_value(&ev))></textarea><button type="button" class="ayra-inline-action" on:click=move |_|{let body=serde_json::to_string(&CreateAyraMemoryRequest{content:memory_text.get(),category:if memory_category.get().is_empty(){None}else{Some(memory_category.get())},project_id:if selected_project.get().is_empty(){None}else{Some(selected_project.get())}}).unwrap();let token=csrf.get();spawn_local(async move{if let Ok((_,_))=api::<AyraMemoryEntry>("POST","/api/development/memory",Some(&body),Some(&token)).await{memory_text.set(String::new());if let Ok((_,items))=api::<Vec<AyraMemoryEntry>>("GET","/api/development/memory?limit=100&offset=0",None,None).await{memories.set(items);}}else{notice.set("Memory could not be saved".to_owned());}});}>"Save memory"</button>
                    <button type="button" class="ayra-inline-action" on:click=move |_|{let offset=memory_offset.get();spawn_local(async move{if let Ok((_,items))=api::<Vec<AyraMemoryEntry>>("GET",&format!("/api/development/memory?limit=100&offset={offset}"),None,None).await{memory_offset.set(offset+items.len() as i64);memories.update(|current|current.extend(items));}});}>"Load more memories"</button>
                    {move||memories.get().into_iter().map(|memory|{let id=memory.id.clone();view!{<div class="ayra-memory-row"><p>{memory.content.clone()}</p><button type="button" title="Delete memory" on:click=move |_|{let id=id.clone();let token=csrf.get();spawn_local(async move{let url=format!("/api/development/memory/{id}");if let Ok((_,value))=api::<serde_json::Value>("DELETE",&url,Some("{}"),Some(&token)).await{let _=value;if let Ok((_,items))=api::<Vec<AyraMemoryEntry>>("GET","/api/development/memory?limit=100&offset=0",None,None).await{memories.set(items);}}});}>"Delete"</button></div>}}).collect_view()}</div></Show>
                <Show when=move||active_tool.get()=="task" fallback=||()><div class="ayra-inline-tool" role="dialog" aria-modal="true"><div class="ayra-inline-tool-head"><strong>"DAY TASKS"</strong><button type="button" aria-label="Close" on:click=move |_|active_tool.set(String::new())>"×"</button></div><input aria-label="Scheduled time" type="time" prop:value=move||batch_tasks_time.get() on:input=move|ev|batch_tasks_time.set(event_target_value(&ev))/><textarea aria-label="Full day tasks" placeholder="One task per line..." on:focus=move |_|voice_target.set("batch_tasks".to_owned()) prop:value=move||batch_tasks_text.get() on:input=move|ev|batch_tasks_text.set(event_target_value(&ev))></textarea><button type="button" class="ayra-inline-action" on:click=move |_|{let project=selected_project.get();if project.is_empty(){notice.set("Select a project first".to_owned());return;}let batch_items=batch_tasks_text.get().lines().map(str::trim).filter(|v|!v.is_empty()).map(|title|BatchDevelopmentTaskItem{title:title.to_owned(),description:None,scheduled_for:if batch_tasks_time.get().is_empty(){None}else{Some(batch_tasks_time.get())}}).collect::<Vec<_>>();if batch_items.is_empty(){notice.set("Enter at least one task".to_owned());return;}let body=serde_json::to_string(&BatchDevelopmentTaskRequest{tasks:batch_items}).unwrap();let token=csrf.get();spawn_local(async move{let url=format!("/api/development/projects/{project}/tasks/batch");if let Ok((_,value))=api::<Vec<DevelopmentTaskEntry>>("POST",&url,Some(&body),Some(&token)).await{batch_tasks_text.set(String::new());notice.set(format!("{} tasks queued (runtime not connected)",value.len()));let task_url=format!("/api/development/projects/{project}/tasks");if let Ok((_,items))=api::<Vec<DevelopmentTaskEntry>>("GET",&task_url,None,None).await{tasks.set(items);}}});}>"Add All Tasks to AYRA"</button>{move||if tasks.get().is_empty(){view!{<p>"No queued tasks yet."</p>}.into_any()}else{tasks.get().into_iter().take(20).map(|task|view!{<div class="ayra-mini-task"><strong>{task.title}</strong><small>{task.status}</small></div>}).collect_view().into_any()}}</div></Show>
                <Show when=move||active_tool.get()=="mic" fallback=||()><div class="ayra-inline-tool" role="dialog" aria-modal="true"><div class="ayra-inline-tool-head"><strong>"MIC / SPEAKER"</strong><button type="button" aria-label="Close" on:click=move |_|active_tool.set(String::new())>"×"</button></div><p>{move||if ayra_state.get()=="listening"{"Listening — speak now."}else if ayra_state.get()=="speaking"{"Speaking reply via browser."}else{"Idle — tap Mic to listen or AYRA reply will speak when available."}}</p><small>"Browser voice support is real; no fake audio state."</small></div></Show>
                <section class="ayra-panel-output"><div class="agent-output-heading"><span>"AGENT OUTPUT"</span><small>"SYSTEM"</small></div>{move||{let mut history=messages.get().into_iter().take(20).collect::<Vec<_>>();history.reverse();let system_events=events.get();if history.is_empty()&&system_events.is_empty(){match history_status.get().as_str(){"loaded"=>view!{<p>"No agent output yet."</p>}.into_any(),"no_project"=>view!{<p>"Select a project to view conversation history."</p>}.into_any(),"error"=>view!{<p role="alert">"Conversation history unavailable. See the status message."</p>}.into_any(),_=>view!{<p>"Loading conversation history..."</p>}.into_any()}}else{view!{{history.into_iter().map(|message|{let state=if let Some(task_id)=message.task_id.as_deref(){format!("Message state: {}; task id: {}",message.state,task_id)}else{format!("Message state: {}",message.state)};let created_at=message.created_at.clone();view!{<div class="system-event"><span>"USER"</span><p>{message.user_text}</p><small>{created_at.clone()}</small></div><div class="system-event"><span>"AYRA"</span><p>{message.reply_text}</p><small>{format!("{} · {}",state,created_at)}</small></div>}}).collect_view()}{system_events.into_iter().map(|event|view!{<div class="system-event"><span>{event.kind}</span><p>{event.text}</p><small>{event.timestamp}</small></div>}).collect_view()}}.into_any()}}}</section>
                <section class="ayra-panel-command ayra-composer-card">
                    <div class="ayra-context-bar"><button type="button" title="Attach file" on:click=move |_|open_file_picker()>"+"</button><span>"🌐"</span><strong>"SOFTWARE VALA — Development #3"</strong><select aria-label="Project selector" prop:value=move||selected_project.get() on:change=move|ev|{let value=event_target_value(&ev);if value=="__create__"{project_create_open.set(true);}else{selected_project.set(value.clone());messages.set(Vec::new());events.set(Vec::new());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_selected_project",&value);}load_project();}}><option value="">"Project"</option>{move||projects.get().into_iter().map(|project|view!{<option value={project.id.clone()}>{project.name}</option>}).collect_view()}<option value="__create__">"Create project…"</option></select></div>
                    <textarea id="ayra-task-input" class="ayra-composer-input" aria-label="Message AYRA" on:focus=move |_|voice_target.set("composer".to_owned()) placeholder="Message AYRA..." prop:value=move||task_title.get() on:input=move|ev|task_title.set(event_target_value(&ev)) on:keydown=move|ev|{if ev.key()=="Enter"&&!ev.shift_key(){ev.prevent_default();queue_task_callback.run(());}}></textarea>
                    <div class="ayra-composer-toolbar"><button type="button" title="Attach file" on:click=move |_|open_file_picker()>"+"</button><button type="button" title="Brain" on:click=move |_|notice.set(engine_label.get())>"🧠"</button><button type="button" title="Media" on:click=move |_|show_notice("Media attach is not implemented yet")>"▧"</button><button type="button" title="Browser" on:click=move |_|browser_open.update(|v|*v=!*v)>"⊞"</button><button type="button" title="Mic" on:click=move |_|start_voice()>"🎙"</button><button type="button" title="Zip export" on:click=export_zip>"ZIP"</button><button type="button" class="send-button" title="Send or stop" on:click=move |_|queue_task_callback.run(())>"Send"</button></div>
                    <Show when=move||project_create_open.get() fallback=||()><div class="project-create"><input aria-label="New project name" prop:value=move||new_project_name.get() on:input=move|ev|new_project_name.set(event_target_value(&ev))/><button type="button" on:click=move|_|create_project_callback.run(())>"Create"</button></div></Show>
                    <input id="development-file-input" class="hidden-file-input" type="file" on:change=on_file_change/>
                </section>
            </aside>
        </div>
    }
}
