use ayraai_shared::*;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde_json::json;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::de::DeserializeOwned;
use std::{cell::{Cell, RefCell}, collections::HashMap, rc::Rc};
use wasm_bindgen::{closure::Closure, JsCast};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, BlobPropertyBag, Headers, HtmlVideoElement, MediaStream, Request, RequestCredentials, RequestInit, RequestMode, Response, RtcConfiguration, RtcPeerConnection, RtcPeerConnectionIceEvent, RtcSdpType, RtcSessionDescriptionInit, RtcTrackEvent, Url};

#[derive(Clone, Copy, PartialEq)] enum Screen { Loading, Setup, Login, App }

thread_local! {
    static LIVE_PEER: RefCell<Option<RtcPeerConnection>> = const { RefCell::new(None) };
    static LIVE_TRACK_HANDLER: RefCell<Option<Closure<dyn FnMut(RtcTrackEvent)>>> = const { RefCell::new(None) };
    static LIVE_ICE_HANDLER: RefCell<Option<Closure<dyn FnMut(RtcPeerConnectionIceEvent)>>> = const { RefCell::new(None) };
    static TASK_POLL_HANDLERS: RefCell<HashMap<i32, Closure<dyn FnMut()>>> = RefCell::new(HashMap::new());
}

fn prime_audio_context(notice: RwSignal<String>) {
    let Some(window) = web_sys::window() else {
        notice.set("Browser audio is unavailable; AYRA cannot play a spoken reply.".to_owned());
        return;
    };
    let manager = match js_sys::Reflect::get(window.as_ref(), &"ayraPortraitAvatar".into()) {
        Ok(manager) if !manager.is_undefined() => manager,
        _ => {
            notice.set("AYRA portrait audio is unavailable.".to_owned());
            return;
        }
    };
    let resume = match js_sys::Reflect::get(&manager, &"resumeAudio".into())
        .ok()
        .and_then(|value| value.dyn_into::<js_sys::Function>().ok())
    {
        Some(resume) => resume,
        None => {
            notice.set("AYRA portrait audio could not be activated.".to_owned());
            return;
        }
    };
    let promise = match resume
        .call0(&manager)
        .ok()
        .and_then(|value| value.dyn_into::<js_sys::Promise>().ok())
    {
        Some(promise) => promise,
        None => {
            notice.set("AYRA portrait audio could not be activated.".to_owned());
            return;
        }
    };
    spawn_local(async move {
        if JsFuture::from(promise).await.is_err() {
            notice.set("AYRA portrait audio could not be activated.".to_owned());
        }
    });
}

fn stop_live_peer() {
    LIVE_PEER.with(|peer| {
        if let Some(peer) = peer.borrow_mut().take() {
            peer.set_ontrack(None);
            peer.set_onicecandidate(None);
            peer.close();
        }
    });
    LIVE_TRACK_HANDLER.with(|handler| { handler.borrow_mut().take(); });
    LIVE_ICE_HANDLER.with(|handler| { handler.borrow_mut().take(); });
    if let Some(document) = web_sys::window().and_then(|window| window.document()) {
        if let Some(video) = document.get_element_by_id("ayra-live-video").and_then(|element| element.dyn_into::<HtmlVideoElement>().ok()) {
            video.set_src_object(None);
        }
    }
}

async fn start_live_peer(
    session: StreamSessionResponse,
    csrf: String,
    error: RwSignal<String>,
) -> Result<(), String> {
    let ice_servers = serde_json::to_string(&session.ice_servers).map_err(|_| "ICE server configuration is invalid".to_owned())?;
    let ice_servers = js_sys::JSON::parse(&ice_servers).map_err(|_| "ICE server configuration could not be parsed".to_owned())?;
    let configuration = RtcConfiguration::new();
    configuration.set_ice_servers(&ice_servers);
    let peer = RtcPeerConnection::new_with_configuration(&configuration).map_err(|_| "WebRTC peer connection could not be created".to_owned())?;
    let offer_sdp = session.offer.get("sdp").and_then(serde_json::Value::as_str)
        .ok_or_else(|| "stream response did not contain offer SDP".to_owned())?;
    let offer = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
    offer.set_sdp(offer_sdp);

    let track_handler = Closure::wrap(Box::new(move |event: RtcTrackEvent| {
        let streams = event.streams();
        if let Some(stream) = streams.get(0).dyn_into::<MediaStream>().ok() {
            if let Some(video) = web_sys::window().and_then(|window| window.document())
                .and_then(|document| document.get_element_by_id("ayra-live-video"))
                .and_then(|element| element.dyn_into::<HtmlVideoElement>().ok())
            {
                video.set_src_object(Some(&stream));
                let _ = video.play();
            }
        }
    }) as Box<dyn FnMut(RtcTrackEvent)>);
    peer.set_ontrack(Some(track_handler.as_ref().unchecked_ref()));

    let candidates_ready = Rc::new(Cell::new(false));
    let queued_candidates = Rc::new(RefCell::new(Vec::<Option<serde_json::Value>>::new()));
    let ice_stream_id = session.stream_id.clone();
    let ice_session_id = session.session_id.clone();
    let ice_csrf = csrf.clone();
    let ice_error = error;
    let ice_ready = candidates_ready.clone();
    let ice_queue = queued_candidates.clone();
    let ice_handler = Closure::wrap(Box::new(move |event: RtcPeerConnectionIceEvent| {
        let candidate = event.candidate().map(|candidate| serde_json::json!({
            "candidate":candidate.candidate(),
            "sdpMid":candidate.sdp_mid(),
            "sdpMLineIndex":candidate.sdp_m_line_index()
        }));
        if !ice_ready.get() {
            ice_queue.borrow_mut().push(candidate);
            return;
        }
        let body = serde_json::to_string(&StreamIceRequest {
            stream_id: ice_stream_id.clone(),
            session_id: ice_session_id.clone(),
            candidate,
        }).unwrap_or_default();
        let token = ice_csrf.clone();
        let error = ice_error;
        spawn_local(async move {
            if let Err(message) = api::<serde_json::Value>("POST", "/api/stream/ice", Some(&body), Some(&token)).await {
                error.set(format!("ICE negotiation failed: {message}"));
            }
        });
    }) as Box<dyn FnMut(RtcPeerConnectionIceEvent)>);
    peer.set_onicecandidate(Some(ice_handler.as_ref().unchecked_ref()));

    if let Err(_) = JsFuture::from(peer.set_remote_description(&offer)).await {
        peer.close();
        return Err("WebRTC offer was rejected by the browser".to_owned());
    }
    let answer_value = JsFuture::from(peer.create_answer()).await.map_err(|_| "WebRTC answer could not be created".to_owned())?;
    let answer: RtcSessionDescriptionInit = answer_value.dyn_into().map_err(|_| "WebRTC answer had an invalid shape".to_owned())?;
    JsFuture::from(peer.set_local_description(&answer)).await.map_err(|_| "WebRTC local description could not be set".to_owned())?;
    let local = peer.local_description().ok_or_else(|| "WebRTC local answer is unavailable".to_owned())?;
    let request = StreamSdpRequest {
        stream_id: session.stream_id.clone(),
        session_id: session.session_id.clone(),
        answer: serde_json::json!({"type":"answer","sdp":local.sdp()}),
    };
    let body = serde_json::to_string(&request).map_err(|_| "WebRTC answer could not be encoded".to_owned())?;
    if let Err(message) = api::<serde_json::Value>("POST", "/api/stream/sdp", Some(&body), Some(&csrf)).await {
        peer.close();
        return Err(format!("stream negotiation failed: {message}"));
    }

    candidates_ready.set(true);
    let queued = queued_candidates.borrow_mut().drain(..).collect::<Vec<_>>();
    for candidate in queued {
        let body = serde_json::to_string(&StreamIceRequest {
            stream_id: session.stream_id.clone(),
            session_id: session.session_id.clone(),
            candidate,
        }).map_err(|_| "ICE candidate could not be encoded".to_owned())?;
        if let Err(message) = api::<serde_json::Value>("POST", "/api/stream/ice", Some(&body), Some(&csrf)).await {
            peer.close();
            return Err(format!("ICE negotiation failed: {message}"));
        }
    }

    LIVE_PEER.with(|active| {
        if let Some(old) = active.borrow_mut().replace(peer) { old.close(); }
    });
    LIVE_TRACK_HANDLER.with(|handler| { *handler.borrow_mut() = Some(track_handler); });
    LIVE_ICE_HANDLER.with(|handler| { *handler.borrow_mut() = Some(ice_handler); });
    Ok(())
}

async fn api<T: DeserializeOwned>(method:&str,url:&str,body:Option<&str>,csrf:Option<&str>) -> Result<(u16,T),String>{
 let window=web_sys::window().ok_or("browser unavailable")?; let headers=Headers::new().map_err(|_|"headers unavailable")?;
 headers.set("accept","application/json").map_err(|_|"headers unavailable")?; if body.is_some(){headers.set("content-type","application/json").map_err(|_|"headers unavailable")?;} if let Some(t)=csrf{headers.set("x-csrf-token",t).map_err(|_|"headers unavailable")?;}
 let o=RequestInit::new(); o.set_method(method); o.set_mode(RequestMode::SameOrigin); o.set_credentials(RequestCredentials::Include); o.set_headers(&headers); if let Some(b)=body{o.set_body(&wasm_bindgen::JsValue::from_str(b));}
 let request=Request::new_with_str_and_init(url,&o).map_err(|_|"request failed")?; let value=JsFuture::from(window.fetch_with_request(&request)).await.map_err(|_|"network failed")?; let response:Response=value.dyn_into().map_err(|_|"response failed")?; let status=response.status(); let text=JsFuture::from(response.text().map_err(|_|"response unavailable")?).await.map_err(|_|"response read failed")?; let text=text.as_string().unwrap_or_default(); if !response.ok(){return Err(serde_json::from_str::<ApiError>(&text).map(|e|e.error).unwrap_or_else(|_|format!("request failed ({status})")));} serde_json::from_str(&text).map(|v|(status,v)).map_err(|_|"invalid response".to_owned())
}
async fn api_empty(method:&str,url:&str,csrf:&str)->Result<u16,String>{
    let window=web_sys::window().ok_or("browser unavailable")?;
    let headers=Headers::new().map_err(|_|"headers unavailable")?;
    headers.set("accept","application/json").map_err(|_|"headers unavailable")?;
    headers.set("x-csrf-token",csrf).map_err(|_|"headers unavailable")?;
    let options=RequestInit::new();
    options.set_method(method);
    options.set_mode(RequestMode::SameOrigin);
    options.set_credentials(RequestCredentials::Include);
    options.set_headers(&headers);
    let request=Request::new_with_str_and_init(url,&options).map_err(|_|"request failed")?;
    let value=JsFuture::from(window.fetch_with_request(&request)).await.map_err(|_|"network failed")?;
    let response:Response=value.dyn_into().map_err(|_|"response failed")?;
    let status=response.status();
    let text=JsFuture::from(response.text().map_err(|_|"response unavailable")?).await
        .map_err(|_|"response read failed")?.as_string().unwrap_or_default();
    if !response.ok(){
        return Err(serde_json::from_str::<ApiError>(&text).map(|error|error.error)
            .unwrap_or_else(|_|format!("request failed ({status})")));
    }
    Ok(status)
}
fn handle_stream_event<T:DeserializeOwned,F:FnMut(&str)>(data:&mut String,on_delta:&mut F,final_response:&mut Option<T>)->Result<(),String>{
 if data.is_empty(){return Ok(())}
 let event:serde_json::Value=serde_json::from_str(data).map_err(|_|"invalid AYRA stream event".to_owned())?;data.clear();
 match event.get("type").and_then(serde_json::Value::as_str){
  Some("delta")=>{let text=event.get("text").and_then(serde_json::Value::as_str).ok_or_else(||"AYRA stream delta did not contain text".to_owned())?;on_delta(text);Ok(())},
  Some("done")=>{let response=event.get("response").cloned().ok_or_else(||"AYRA stream did not include its final response".to_owned())?;*final_response=Some(serde_json::from_value(response).map_err(|_|"invalid final AYRA response".to_owned())?);Ok(())},
  Some("error")=>Err(event.get("error").and_then(serde_json::Value::as_str).ok_or_else(||"AYRA stream error did not include details".to_owned())?.to_owned()),
  _=>Err("AYRA stream contained an unknown event".to_owned()),
 }
}
fn handle_sse_line<T:DeserializeOwned,F:FnMut(&str)>(line:&[u8],data:&mut String,on_delta:&mut F,final_response:&mut Option<T>)->Result<(),String>{
 let line=line.strip_suffix(b"\r").unwrap_or(line);
 if line.is_empty(){return handle_stream_event(data,on_delta,final_response)}
 if let Some(value)=line.strip_prefix(b"data:"){
  let value=std::str::from_utf8(value).map_err(|_|"AYRA stream contained invalid UTF-8".to_owned())?;
  data.push_str(value.strip_prefix(' ').unwrap_or(value));
 }
 Ok(())
}
async fn api_stream<T:DeserializeOwned,F:FnMut(&str)>(url:&str,body:&str,csrf:&str,mut on_delta:F)->Result<(u16,T),String>{
 let window=web_sys::window().ok_or("browser unavailable")?;let headers=Headers::new().map_err(|_|"headers unavailable")?;
 headers.set("accept","text/event-stream").map_err(|_|"headers unavailable")?;headers.set("content-type","application/json").map_err(|_|"headers unavailable")?;headers.set("x-csrf-token",csrf).map_err(|_|"headers unavailable")?;
 let options=RequestInit::new();options.set_method("POST");options.set_mode(RequestMode::SameOrigin);options.set_credentials(RequestCredentials::Include);options.set_headers(&headers);options.set_body(&wasm_bindgen::JsValue::from_str(body));
 let request=Request::new_with_str_and_init(url,&options).map_err(|_|"request failed")?;
 let value=JsFuture::from(window.fetch_with_request(&request)).await.map_err(|_|"network failed")?;let response:Response=value.dyn_into().map_err(|_|"response failed")?;let status=response.status();
 if !response.ok(){let text=JsFuture::from(response.text().map_err(|_|"response unavailable")?).await.map_err(|_|"response read failed")?.as_string().ok_or_else(||"error response was not text".to_owned())?;return Err(serde_json::from_str::<ApiError>(&text).map(|error|error.error).unwrap_or_else(|_|format!("request failed ({status})")));}
 let body=js_sys::Reflect::get(response.as_ref(),&"body".into()).map_err(|_|"response stream unavailable")?;
 if body.is_null()||body.is_undefined(){return Err("response did not include a readable stream".to_owned());}
 let get_reader=js_sys::Reflect::get(&body,&"getReader".into()).map_err(|_|"response stream reader unavailable")?.dyn_into::<js_sys::Function>().map_err(|_|"response stream reader unavailable")?;
 let reader=get_reader.call0(&body).map_err(|_|"response stream reader could not be created")?;
 let read=js_sys::Reflect::get(&reader,&"read".into()).map_err(|_|"response stream read unavailable")?.dyn_into::<js_sys::Function>().map_err(|_|"response stream read unavailable")?;
 let mut bytes=Vec::new();let mut event_data=String::new();let mut final_response=None;
 loop{
  let promise=read.call0(&reader).map_err(|_|"response stream read failed")?.dyn_into::<js_sys::Promise>().map_err(|_|"response stream reader returned an invalid result")?;
  let item=JsFuture::from(promise).await.map_err(|_|"response stream read failed")?;
  let done=js_sys::Reflect::get(&item,&"done".into()).map_err(|_|"response stream completion state unavailable")?.as_bool().ok_or_else(||"response stream returned an invalid completion state".to_owned())?;
  if done{break;}
  let value=js_sys::Reflect::get(&item,&"value".into()).map_err(|_|"response stream chunk unavailable")?;
  let chunk=js_sys::Uint8Array::new(&value);let mut chunk_bytes=vec![0;chunk.length() as usize];chunk.copy_to(&mut chunk_bytes);bytes.extend(chunk_bytes);
  while let Some(newline)=bytes.iter().position(|byte|*byte==b'\n'){
   let mut line=bytes.drain(..=newline).collect::<Vec<_>>();line.pop();
   handle_sse_line(&line,&mut event_data,&mut on_delta,&mut final_response)?;
  }
 }
 if !bytes.is_empty(){handle_sse_line(&bytes,&mut event_data,&mut on_delta,&mut final_response)?;}
 handle_stream_event(&mut event_data,&mut on_delta,&mut final_response)?;
 final_response.map(|response|(status,response)).ok_or_else(||"AYRA stream ended before its final response".to_owned())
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
 let items=if role=="boss" { vec![("Boss Approval","/boss","✓")]} else { vec![("Overview","/","⌂"),("Boss Approval","/boss","✓"),("AYRA AI CEO","/ceo","AI"),("Tenants & Roles","/super-admin/tenants","T"),("Devices","/super-admin/devices","D"),("Development","/development","D"),("Ayra Agent","/ayra-agent","A"),("Factory","/factory","F"),("Browser AI","/browser-ai","B"),("Git","/git","G"),("Deploy","/deploy","↗"),("Marketplace","/marketplace","M"),("Leads","/leads","L"),("Support","/support","S"),("Settings","/settings","⚙"),("SEO","/seo","S")]}; let current=route();
 view!{<aside class="sidebar"><Brand/><nav>{items.into_iter().map(|(label,path,icon)|{let active=current==path|| (path=="/"&&current=="/");view!{<a class=if active{"nav-item active"}else{"nav-item"} href=path><span class="nav-icon">{icon}</span><span>{label}</span>{if path!="/"&&matches!(path,"/development"|"/marketplace"|"/leads"|"/support"|"/settings"){view!{<small>"Phase 2"</small>}.into_any()}else{().into_any()}}</a>}}).collect_view()}</nav><div class="sidebar-foot"><span class="status-dot success"></span><span>"Secure session"</span></div></aside>}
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
                <h1>{move||match route().as_str(){"/boss"=>"Boss Approval", "/ceo"=>"AYRA AI CEO Control", "/super-admin/tenants"=>"Tenants & Roles", "/super-admin/devices"=>"Devices & Pairing", "/development"=>"Development", "/factory"=>"Factory", "/browser-ai"=>"Browser AI", "/git"=>"Git", "/deploy"=>"Deploy & Monitor", "/cybersecurity"=>"Cybersecurity", "/influencers"=>"Influencer Management", _=>"Super Admin Overview"}}</h1>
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

#[component]
fn Overview() -> impl IntoView {
    let data = RwSignal::new(None::<OverviewResponse>);
    let audits = RwSignal::new(Vec::<AuditLogEntry>::new());
    let load = move || {
        spawn_local(async move {
            if let Ok((_, value)) =
                api::<OverviewResponse>("GET", "/api/super-admin/overview", None, None).await
            {
                data.set(Some(value));
            }
            if let Ok((_, value)) =
                api::<Vec<AuditLogEntry>>("GET", "/api/super-admin/audit-logs", None, None).await
            {
                audits.set(value);
            }
        });
    };
    load();
    view! {
        <div class="page">
            <div class="welcome-row">
                <div>
                    <h2>"System overview"</h2>
                    <p>"Live status from the AYRA AI control plane."</p>
                </div>
                <button class="secondary-button" on:click=move |_| load()>"Refresh"</button>
            </div>
            <div class="metric-grid">
                <Metric label="SYSTEM HEALTH" value=move || data.get().map(|v| v.system_health).unwrap_or_else(|| "unknown".to_owned()) note="Backend process"/>
                <Metric label="DATABASE" value=move || data.get().map(|v| v.database_health).unwrap_or_else(|| "unknown".to_owned()) note="SQLite storage"/>
                <Metric label="SUPER ADMINS" value=move || data.get().map(|v| v.super_admin_count.to_string()).unwrap_or_else(|| "—".to_owned()) note="Authenticated administrators"/>
                <Metric label="PENDING APPROVALS" value=move || data.get().map(|v| v.pending_approvals.to_string()).unwrap_or_else(|| "—".to_owned()) note="Honest queue count"/>
            </div>
            <div class="content-grid">
                <article class="panel-card">
                    <div class="card-heading">
                        <div><span class="eyebrow">"LIVE"</span><h3>"Domain & HTTPS"</h3></div>
                        <span class="status-pill">{move || data.get().as_ref().map(|v| v.system_health.clone()).unwrap_or_else(|| "unknown".to_owned())}</span>
                    </div>
                    <dl>
                        <div><dt>"Domain"</dt><dd>{move || data.get().map(|v| if v.domain.trim().is_empty() { "unknown".to_owned() } else { v.domain }).unwrap_or_else(|| "unknown".to_owned())}</dd></div>
                        <div><dt>"HTTPS"</dt><dd>{move || data.get().map(|v| if v.https { "enabled".to_owned() } else { "not detected".to_owned() }).unwrap_or_else(|| "unknown".to_owned())}</dd></div>
                        <div><dt>"Database health"</dt><dd>{move || data.get().map(|v| v.database_health).unwrap_or_else(|| "unknown".to_owned())}</dd></div>
                    </dl>
                </article>
                <article class="panel-card">
                    <div class="card-heading">
                        <div><span class="eyebrow">"AUDIT"</span><h3>"Recent security activity"</h3></div>
                        <span class="count-badge">{move || audits.get().len().to_string()}</span>
                    </div>
                    <div class="audit-list">
                        {move || if audits.get().is_empty() {
                            view! { <EmptyState title="No audit activity"/> }.into_any()
                        } else {
                            audits.get().into_iter().take(8).map(|entry| view! {
                                <div class="audit-row">
                                    <span class="status-dot success"></span>
                                    <div><strong>{entry.action}</strong><small>{entry.actor_email.unwrap_or_else(|| "system".to_owned())}</small></div>
                                    <time>{entry.created_at}</time>
                                </div>
                            }).collect_view().into_any()
                        }}
                    </div>
                </article>
            </div>
        </div>
    }
}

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


fn load_tenants_page(
    tenants: RwSignal<Vec<TenantEntry>>,
    users: RwSignal<Vec<UserEntry>>,
    error: RwSignal<String>,
) {
    spawn_local(async move {
        match api::<Vec<TenantEntry>>("GET", "/api/super-admin/tenants", None, None).await {
            Ok((_, value)) => tenants.set(value),
            Err(message) => {
                error.set(message);
                return;
            }
        }
        match api::<Vec<UserEntry>>("GET", "/api/super-admin/users", None, None).await {
            Ok((_, value)) => users.set(value),
            Err(message) => error.set(message),
        }
    });
}

#[derive(Clone, serde::Deserialize)]
struct DeviceAdminEntry {
    id: String,
    tenant_id: String,
    user_id: String,
    hardware_hash: String,
    entitlement: String,
    status: String,
    paired_at: i64,
    last_seen: i64,
    revoked_at: Option<i64>,
}

#[derive(Clone, serde::Deserialize)]
struct PairingRequestEntry {
    id: String,
    created_at: i64,
    expires_at: i64,
}

fn load_device_admin(
    devices: RwSignal<Vec<DeviceAdminEntry>>,
    requests: RwSignal<Vec<PairingRequestEntry>>,
    error: RwSignal<String>,
) {
    spawn_local(async move {
        match api::<Vec<DeviceAdminEntry>>("GET", "/api/super-admin/devices", None, None).await {
            Ok((_, rows)) => devices.set(rows),
            Err(message) => error.set(message),
        }
        match api::<Vec<PairingRequestEntry>>(
            "GET",
            "/api/super-admin/device-pairings",
            None,
            None,
        )
        .await
        {
            Ok((_, rows)) => requests.set(rows),
            Err(message) => error.set(message),
        }
    });
}

fn device_action(
    id: String,
    action: &'static str,
    csrf: String,
    devices: RwSignal<Vec<DeviceAdminEntry>>,
    requests: RwSignal<Vec<PairingRequestEntry>>,
    error: RwSignal<String>,
) {
    let url = format!("/api/super-admin/devices/{id}/{action}");
    let body = (action == "revoke").then(|| json!({"reason": "admin_revoked"}).to_string());
    spawn_local(async move {
        match api::<serde_json::Value>("POST", &url, body.as_deref(), Some(&csrf)).await {
            Ok(_) => load_device_admin(devices, requests, error),
            Err(message) => error.set(message),
        }
    });
}

#[component]
fn DevicesPage(csrf: RwSignal<String>) -> impl IntoView {
    let devices = RwSignal::new(Vec::<DeviceAdminEntry>::new());
    let requests = RwSignal::new(Vec::<PairingRequestEntry>::new());
    let error = RwSignal::new(String::new());
    let user_code = RwSignal::new(String::new());
    let tenant_id = RwSignal::new(String::new());
    let user_id = RwSignal::new(String::new());
    let entitlement = RwSignal::new("trial".to_owned());
    load_device_admin(devices, requests, error);

    let approve = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let body = json!({
            "user_code": user_code.get().trim().to_uppercase(),
            "tenant_id": tenant_id.get().trim(),
            "user_id": user_id.get().trim(),
            "entitlement": entitlement.get()
        })
        .to_string();
        let token = csrf.get();
        spawn_local(async move {
            match api::<serde_json::Value>(
                "POST",
                "/api/super-admin/device-pairings/approve",
                Some(&body),
                Some(&token),
            )
            .await
            {
                Ok(_) => {
                    user_code.set(String::new());
                    load_device_admin(devices, requests, error);
                }
                Err(message) => error.set(message),
            }
        });
    };

    view! {
        <div class="page">
            <div class="page-heading">
                <div>
                    <span class="eyebrow">"DEVICE PROTECTION"</span>
                    <h2>"Devices & Pairing"</h2>
                    <p>"Approve one-time pairing codes, inspect device leases, and pause or revoke access."</p>
                </div>
            </div>
            <p class="dashboard-error" role="alert">{move || error.get()}</p>
            <div class="content-grid">
                <article class="panel-card">
                    <h3>"Approve a device"</h3>
                    <p class="hint">"Ask the device owner for the 8-character code shown in their client. Codes expire in 10 minutes and can be used once."</p>
                    <form class="stack-form" on:submit=approve>
                        <label><span>"Pairing code"</span><input maxlength="8" autocomplete="off" prop:value=move || user_code.get() on:input=move |event| user_code.set(event_target_value(&event).to_uppercase()) required/></label>
                        <label><span>"Tenant ID"</span><input prop:value=move || tenant_id.get() on:input=move |event| tenant_id.set(event_target_value(&event)) required/></label>
                        <label><span>"User ID"</span><input prop:value=move || user_id.get() on:input=move |event| user_id.set(event_target_value(&event)) required/></label>
                        <label><span>"Entitlement"</span><select prop:value=move || entitlement.get() on:change=move |event| entitlement.set(event_target_value(&event))><option value="trial">"24-hour trial"</option><option value="paid">"Paid (admin verified)"</option></select></label>
                        <button class="primary-button">"Approve pairing"</button>
                    </form>
                </article>
                <article class="panel-card">
                    <h3>"Pending requests"</h3>
                    {move || if requests.get().is_empty() {
                        view! { <p>"No pending pairing requests."</p> }.into_any()
                    } else {
                        requests.get().into_iter().map(|request| view! {
                            <div class="record-row">
                                <span>{format!("Request {}", request.id)}</span>
                                <small>{format!("Created {} · expires {}", request.created_at, request.expires_at)}</small>
                            </div>
                        }).collect_view().into_any()
                    }}
                </article>
            </div>
            <article class="panel-card">
                <h3>"Paired devices"</h3>
                <button type="button" class="secondary-button" on:click=move |_| load_device_admin(devices, requests, error)>"Refresh devices"</button>
                {move || if devices.get().is_empty() {
                    view! { <p>"No paired devices."</p> }.into_any()
                } else {
                    devices.get().into_iter().map(|device| {
                        let pause_id = device.id.clone();
                        let resume_id = device.id.clone();
                        let revoke_id = device.id.clone();
                        let state = device.status.clone();
                        view! {
                            <div class="record-row device-record">
                                <div>
                                    <strong>{device.id.clone()}</strong>
                                    <span>{format!("{} · {} · tenant {} · user {}", device.status, device.entitlement, device.tenant_id, device.user_id)}</span>
                                    <small>{format!("paired {} · last heartbeat {} · fingerprint {}", device.paired_at, device.last_seen, device.hardware_hash)}</small>
                                    {device.revoked_at.map(|stamp| view! { <small>{format!("revoked {stamp}")}</small> })}
                                </div>
                                <div class="device-actions">
                                    {if state == "active" {
                                        view! { <button type="button" class="secondary-button" on:click=move |_| device_action(pause_id.clone(), "pause", csrf.get(), devices, requests, error)>"Pause"</button> }.into_any()
                                    } else if state == "paused" {
                                        view! { <button type="button" class="secondary-button" on:click=move |_| device_action(resume_id.clone(), "resume", csrf.get(), devices, requests, error)>"Resume"</button> }.into_any()
                                    } else { ().into_any() }}
                                    {if state != "revoked" {
                                        view! { <button type="button" class="secondary-button" on:click=move |_| device_action(revoke_id.clone(), "revoke", csrf.get(), devices, requests, error)>"Revoke"</button> }.into_any()
                                    } else { ().into_any() }}
                                </div>
                            </div>
                        }
                    }).collect_view().into_any()
                }}
            </article>
        </div>
    }
}

#[component]
fn TenantsPage(csrf: RwSignal<String>) -> impl IntoView {
    let tenants = RwSignal::new(Vec::<TenantEntry>::new());
    let users = RwSignal::new(Vec::<UserEntry>::new());
    let error = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let owner = RwSignal::new(String::new());
    let kind = RwSignal::new("reseller".to_owned());
    let email = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let role = RwSignal::new("reseller".to_owned());
    let tenant_id = RwSignal::new(String::new());
    load_tenants_page(tenants, users, error);

    let create_tenant = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let body = serde_json::to_string(&CreateTenantRequest {
            name: name.get(),
            tenant_type: kind.get(),
            owner_email: owner.get(),
        }).unwrap();
        let token = csrf.get();
        spawn_local(async move {
            match api::<serde_json::Value>("POST", "/api/super-admin/tenants", Some(&body), Some(&token)).await {
                Ok(_) => {
                    name.set(String::new());
                    owner.set(String::new());
                    load_tenants_page(tenants, users, error);
                }
                Err(message) => error.set(message),
            }
        });
    };
    let create_user = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let body = serde_json::to_string(&CreateUserRequest {
            email: email.get(),
            password: password.get(),
            role: role.get(),
            tenant_id: if tenant_id.get().is_empty() { None } else { Some(tenant_id.get()) },
        }).unwrap();
        let token = csrf.get();
        spawn_local(async move {
            match api::<serde_json::Value>("POST", "/api/super-admin/users", Some(&body), Some(&token)).await {
                Ok(_) => {
                    email.set(String::new());
                    password.set(String::new());
                    tenant_id.set(String::new());
                    load_tenants_page(tenants, users, error);
                }
                Err(message) => error.set(message),
            }
        });
    };
    view! {
        <div class="page">
            <div class="page-heading">
                <div><span class="eyebrow">"FOUNDATION"</span><h2>"Tenants & Roles"</h2><p>"Create real tenant and role records; passwords are hashed."</p></div>
            </div>
            <div class="content-grid">
                <article class="panel-card">
                    <h3>"Create tenant"</h3>
                    <form class="stack-form" on:submit=create_tenant>
                        <label><span>"Tenant name"</span><input prop:value=move || name.get() on:input=move |event| name.set(event_target_value(&event)) required/></label>
                        <label><span>"Owner email"</span><input type="email" prop:value=move || owner.get() on:input=move |event| owner.set(event_target_value(&event)) required/></label>
                        <label><span>"Type"</span><select prop:value=move || kind.get() on:change=move |event| kind.set(event_target_value(&event))><option value="reseller">"Reseller"</option><option value="franchise">"Franchise"</option><option value="client">"Client"</option></select></label>
                        <button class="primary-button">"Create tenant"</button>
                    </form>
                </article>
                <article class="panel-card">
                    <h3>"Create user"</h3>
                    <p class="hint">"Matching owner email and role auto-links one tenant. Use a separate email from any Super Admin; enter a Tenant ID if the match is ambiguous."</p>
                    <form class="stack-form" on:submit=create_user>
                        <label><span>"Email"</span><input type="email" prop:value=move || email.get() on:input=move |event| email.set(event_target_value(&event)) required/></label>
                        <label><span>"Password"</span><input type="password" minlength="12" prop:value=move || password.get() on:input=move |event| password.set(event_target_value(&event)) required/></label>
                        <label><span>"Role"</span><select prop:value=move || role.get() on:change=move |event| role.set(event_target_value(&event))><option value="reseller">"Reseller"</option><option value="franchise">"Franchise"</option><option value="franchise_manager">"Franchise Manager"</option><option value="client">"Client"</option><option value="boss">"Boss"</option></select></label>
                        <label><span>"Tenant ID (optional)"</span><input prop:value=move || tenant_id.get() on:input=move |event| tenant_id.set(event_target_value(&event))/></label>
                        <button class="primary-button">"Create user"</button>
                    </form>
                </article>
            </div>
            <p class="dashboard-error" role="alert">{move || error.get()}</p>
            <div class="content-grid">
                <article class="panel-card">
                    <h3>"Tenants"</h3>
                    {move || if tenants.get().is_empty() {
                        view! { <EmptyState title="No tenants"/> }.into_any()
                    } else {
                        tenants.get().into_iter().map(|tenant| view! {
                            <div class="record-row">
                                <strong>{tenant.name}</strong>
                                <span>{tenant.tenant_type}</span>
                                <small>{tenant.owner_email}</small>
                                <code>{tenant.id}</code>
                            </div>
                        }).collect_view().into_any()
                    }}
                </article>
                <article class="panel-card">
                    <h3>"Users"</h3>
                    {move || if users.get().is_empty() {
                        view! { <EmptyState title="No users"/> }.into_any()
                    } else {
                        users.get().into_iter().map(|user| view! {
                            <div class="record-row">
                                <strong>{user.email}</strong>
                                <span>{user.role}</span>
                                <small>{user.status}</small>
                                {user.tenant_id.map(|id| view! { <code>{id}</code> })}
                            </div>
                        }).collect_view().into_any()
                    }}
                </article>
            </div>
        </div>
    }
}

#[component]
fn AyraMouthSprite() -> impl IntoView {
    view! {
        <svg class="ayra-avatar-mouth-sprite" viewBox="0 0 100 48" aria-hidden="true" focusable="false">
            <g data-mouth-frame="X">
                <path d="M12 24 C25 17 38 17 50 21 C62 17 75 17 88 24 C75 31 63 34 50 34 C37 34 25 31 12 24Z" fill="#b45e6b" stroke="#7a3945" stroke-width="2"/>
            </g>
            <g data-mouth-frame="A">
                <path d="M10 22 C25 16 38 17 50 21 C62 17 75 16 90 22 C76 28 63 30 50 30 C37 30 24 28 10 22Z" fill="#9d4c5a" stroke="#6b303d" stroke-width="2"/>
            </g>
            <g data-mouth-frame="B">
                <path d="M12 20 C27 15 39 16 50 19 C61 16 73 15 88 20 C77 30 64 32 50 32 C36 32 23 30 12 20Z" fill="#4a2029" stroke="#713441" stroke-width="2"/>
                <path d="M24 21 C34 18 42 19 50 21 C58 19 66 18 76 21 L72 25 C63 23 57 23 50 25 C43 23 37 23 28 25Z" fill="#f3d9d7"/>
            </g>
            <g data-mouth-frame="C">
                <path d="M17 17 C30 12 41 13 50 16 C59 13 70 12 83 17 C80 32 68 39 50 40 C32 39 20 32 17 17Z" fill="#35141d" stroke="#8c4653" stroke-width="3"/>
                <path d="M26 19 C36 16 43 17 50 19 C57 17 64 16 74 19 L70 25 C62 23 56 23 50 25 C44 23 38 23 30 25Z" fill="#f1d4d1"/>
                <path d="M35 32 Q50 36 65 32 Q58 39 50 39 Q42 39 35 32Z" fill="#a84f5b"/>
            </g>
            <g data-mouth-frame="D">
                <path d="M20 11 C33 7 42 8 50 11 C58 8 67 7 80 11 C81 31 69 44 50 45 C31 44 19 31 20 11Z" fill="#2b1018" stroke="#8b4552" stroke-width="3"/>
                <path d="M29 14 C38 11 44 12 50 14 C56 12 62 11 71 14 L68 22 C61 20 56 20 50 22 C44 20 39 20 32 22Z" fill="#f4dcda"/>
                <path d="M34 34 Q50 40 66 34 Q60 44 50 44 Q40 44 34 34Z" fill="#a94856"/>
            </g>
            <g data-mouth-frame="E">
                <path d="M25 14 C35 10 43 11 50 14 C57 11 65 10 75 14 C76 29 66 38 50 39 C34 38 24 29 25 14Z" fill="#35141d" stroke="#8c4653" stroke-width="3"/>
                <path d="M35 17 C41 15 46 16 50 17 C54 16 59 15 65 17 L63 23 C58 21 54 21 50 23 C46 21 42 21 37 23Z" fill="#f1d4d1"/>
                <path d="M38 32 Q50 36 62 32 Q57 38 50 38 Q43 38 38 32Z" fill="#a84f5b"/>
            </g>
            <g data-mouth-frame="F">
                <path d="M22 18 C31 13 42 13 50 17 C58 13 69 13 78 18 C75 31 65 37 50 38 C35 37 25 31 22 18Z" fill="#4a1c27" stroke="#8c4653" stroke-width="3"/>
                <path d="M32 20 C39 16 45 16 50 19 C55 16 61 16 68 20 C63 25 57 27 50 27 C43 27 37 25 32 20Z" fill="#a84f5b"/>
            </g>
        </svg>
    }
}

#[component]
fn AyraAvatarVideo(
    class: &'static str,
    state: RwSignal<String>,
    mouth_pulse: RwSignal<bool>,
) -> impl IntoView {
    view! {
        <figure
            class="ayra-avatar-stage"
            data-avatar-variant=class
            data-state=move || state.get().to_ascii_lowercase()
            data-mouth-pulse=move || if mouth_pulse.get() { "true" } else { "false" }
            data-mouth-shape="X"
            data-mouth-open="0"
            data-speaking="false"
        >
            <div class="ayra-avatar-scene">
                <div class="ayra-avatar-portrait-frame">
                    <img
                        class=format!("ayra-avatar-video {class}")
                        src="/ayra-portrait.png"
                        alt="AYRA original portrait"
                    />
                    <div class="ayra-avatar-face-overlay" aria-hidden="true">
                        <span class="ayra-avatar-eye-lid left"></span>
                        <span class="ayra-avatar-eye-lid right"></span>
                        <AyraMouthSprite/>
                    </div>
                </div>
            </div>
        </figure>
    }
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
    let mouth_pulse=RwSignal::new(false);
    let voice_runtime=RwSignal::new("Checking voice engines...".to_owned());
    spawn_local(async move{match api::<serde_json::Value>("GET","/api/development/voice/status",None,None).await{Ok((_,value))=>voice_runtime.set(format!("Backend STT: {} · TTS: {}",value.get("stt").and_then(|v|v.as_str()).unwrap_or("unavailable"),value.get("tts").and_then(|v|v.as_str()).unwrap_or("unavailable"))),Err(error)=>voice_runtime.set(format!("Voice status unavailable: {error}"))}});

    let load_keys=move||{spawn_local(async move{match api::<Vec<AyraKeyEntry>>("GET","/api/development/keys",None,None).await{Ok((_,value))=>{key_count.set(value.len());keys.set(value);},Err(error)=>notice.set(error)}});};
    load_keys();

    let load_memories=move||{spawn_local(async move{match api::<Vec<AyraMemoryEntry>>("GET","/api/development/memory?limit=100&offset=0",None,None).await{Ok((_,value))=>{memory_offset.set(value.len() as i64);memories.set(value);},Err(error)=>notice.set(error)}});};
    let load_tasks=move||{let project=selected_project.get();if project.is_empty(){tasks.set(Vec::new());return;}spawn_local(async move{match api::<Vec<DevelopmentTaskEntry>>("GET",&format!("/api/development/projects/{project}/tasks"),None,None).await{Ok((_,value))=>tasks.set(value),Err(error)=>notice.set(error)}});};
    let load_tasks_for_poll=load_tasks.clone();
    let active_for_task_poll=active;
    if let Some(window)=web_sys::window(){
        let poll=Closure::wrap(Box::new(move||{
            if active_for_task_poll.get()=="task"{load_tasks_for_poll();}
        }) as Box<dyn FnMut()>);
        if let Ok(interval)=window.set_interval_with_callback_and_timeout_and_arguments_0(poll.as_ref().unchecked_ref(),5000){
            TASK_POLL_HANDLERS.with(|handlers|{handlers.borrow_mut().insert(interval,poll);});
            on_cleanup(move||{
                if let Some(window)=web_sys::window(){window.clear_interval_with_handle(interval);}
                TASK_POLL_HANDLERS.with(|handlers|{handlers.borrow_mut().remove(&interval);});
            });
        }
    }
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
        if !voice_muted.get(){prime_audio_context(notice);}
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

    let send_message=move||{
        let project=selected_project.get();
        let text=message_text.get().trim().to_owned();
        if project.is_empty(){notice.set("Select a project before sending to AYRA.".to_owned());return;}
        if text.is_empty(){notice.set("Enter a message for AYRA first.".to_owned());return;}
        if !voice_muted.get(){prime_audio_context(notice);}
        let lang=language.get();
        let body=serde_json::to_string(&AyraMessageRequest{text:text.clone(),input_mode:"text".to_owned(),language_hint:if lang=="auto"{None}else{Some(lang)}}).unwrap();
        let token=csrf.get();
        let url=format!("/api/development/projects/{project}/ayra/messages/stream");
        output_text.set(String::new());
        mic_state.set("Thinking".to_owned());
        spawn_local(async move{
            let output=output_text;
            let state=mic_state;
            let result=api_stream::<AyraMessageResponse,_>(&url,&body,&token,move|delta|{
                output.update(|text|text.push_str(delta));
                state.set("Replying".to_owned());
            }).await;
            match result{
                Ok((_,response))=>{
                    message_text.set(String::new());
                    output_text.set(response.reply_text.clone());
                    notice.set(format!("{} · {}",response.translated_text,response.note));
                    if voice_muted.get(){mic_state.set("Idle".to_owned());}
                    else{
                        mic_state.set("Preparing speech".to_owned());
                        speak_with_kokoro(
                            response.reply_text.clone(),
                            text.clone(),
                            local_tts_language(&response.reply_text,&response.reply_lang),
                            csrf.get(),
                            mic_state,
                            "Speaking",
                            "Idle",
                            mouth_pulse,
                            notice,
                        );
                    }
                },
                Err(error)=>{notice.set(error);mic_state.set("Idle".to_owned());}
            }
        });
    };

    let send_message_for_enter=send_message.clone();
    let load_tasks_for_drawer=load_tasks.clone();
    let load_projects_for_drawer=load_projects.clone();

    view! {
        <aside class="shared-ayra-panel" style="grid-template-rows:minmax(260px,55%) 44px minmax(90px,1fr) 170px !important" aria-label="AYRA panel"><Show when=move||!active.get().is_empty() fallback=||()><div class="drawer-scrim" role="presentation" on:click=move |_|active.set(String::new())></div></Show>
            <button type="button" class="mobile-ayra-toggle" aria-label="Open AYRA panel">"AYRA"</button>
            <section class="shared-ayra-top">
                <div class="shared-ayra-identity"><AyraAvatarVideo class="shared-ayra-video" state=mic_state mouth_pulse/></div>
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
                    {move||if tasks.get().is_empty(){view!{<p>"No tasks for this project."</p>}.into_any()}else{tasks.get().into_iter().take(20).map(|task|{let status_class=format!("task-status-badge {}",task_status_class(&task.status));view!{<div class="ayra-mini-task"><div class="ayra-mini-task-heading"><strong>{task.title}</strong><span class={status_class}>{task.status}</span></div>{task.note.map(|note|view!{<small class="ayra-mini-task-note">{note}</small>})}{task.completed_at.map(|completed_at|view!{<small class="ayra-mini-task-meta">{"Completed "}{completed_at}</small>})}{(task.retries>0).then(||view!{<small class="ayra-mini-task-meta">{format!("Retries: {}",task.retries)}</small>})}</div>}}).collect_view().into_any()}}
                </div>
            </Show>
            <Show when=move||active.get()=="mic" fallback=||()><div class="ayra-inline-tool" role="dialog" aria-modal="true" aria-label="Voice controls"><div class="ayra-inline-tool-head"><strong>"MIC / SPEAKER"</strong><button type="button" aria-label="Close voice controls" on:click=move |_|active.set(String::new())>"×"</button></div><p>{move||format!("{} · {}",mic_state.get(),voice_runtime.get())}</p><button type="button" class="ayra-inline-action" on:click=move |_|start_mic()>{move||if mic_state.get()=="Listening"{"Stop listening"}else{"Start browser dictation"}}</button><label for="shared-language">"Language"</label><select id="shared-language" aria-label="Voice language" prop:value=move||language.get() on:change=move|event|{let value=event_target_value(&event);language.set(value.clone());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_language",&value);}}><option value="auto">"Auto"</option><option value="en">"English"</option><option value="hi">"Hindi"</option></select><label><input type="checkbox" prop:checked=move||voice_muted.get() on:change=move|event|{let muted=event_target::<web_sys::HtmlInputElement>(&event).checked();voice_muted.set(muted);if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_voice_muted",if muted{"true"}else{"false"});}}/>"Mute spoken replies"</label><small>"Voice input uses browser SpeechRecognition; spoken replies use local Kokoro with offline Rhubarb lip-sync and no browser TTS fallback."</small></div></Show>
            <section class="shared-ayra-output"><div class="agent-output-heading"><span>"AGENT OUTPUT"</span><small>"SYSTEM"</small></div><p role="log" aria-live="polite">{move||if output_text.get().is_empty(){"No agent output yet.".to_owned()}else{output_text.get()}}</p><p class="drawer-notice" role="status">{move||notice.get()}</p></section>
            <section class="shared-ayra-command ayra-composer-card"><div class="ayra-context-bar"><span>"🌐"</span><select aria-label="Project context" prop:value=move||selected_project.get() on:change=move|event|{let value=event_target_value(&event);selected_project.set(value.clone());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_selected_project",&value);}load_tasks_for_drawer();}><option value="">"Select project"</option>{move||projects.get().into_iter().map(|project|view!{<option value={project.id.clone()}>{project.name}</option>}).collect_view()}</select></div><textarea class="ayra-composer-input" aria-label="Message AYRA" placeholder="Message AYRA..." prop:value=move||message_text.get() on:input=move|event|message_text.set(event_target_value(&event)) on:keydown=move|event|{if event.key()=="Enter"&&!event.shift_key(){event.prevent_default();send_message_for_enter();}}></textarea><div class="ayra-composer-toolbar"><button type="button" title="Open Brain" aria-label="Open Brain" on:click=move |_|{active.set("brain".to_owned());load_memories();}>"🧠"</button><button type="button" title="Start voice dictation" aria-label="Start voice dictation" on:click=move |_|start_mic()>"🎙"</button><button type="button" class="send-button" on:click=move |_|send_message()>"Send"</button></div></section>
        </aside>
    }
}

#[component]
fn AyraAgentPage(csrf: RwSignal<String>) -> impl IntoView {
    let runtime = RwSignal::new(None::<AyraDevelopmentStatus>);
    let provider = RwSignal::new("ollama".to_owned());
    let model = RwSignal::new(String::new());
    let blazer = RwSignal::new("ivory_silk_blazer".to_owned());
    let hairstyle = RwSignal::new("neat_low_bun".to_owned());
    let impression = RwSignal::new("friendly_warm".to_owned());
    let accent = RwSignal::new("auto".to_owned());
    let active_accent = RwSignal::new(AccentStyle::NeutralEnglish);
    let mode = RwSignal::new("talk_clip".to_owned());
    let message = RwSignal::new(String::new());
    let history = RwSignal::new(Vec::<AgentChatTurn>::new());
    let image_url = RwSignal::new(String::new());
    let result_video = RwSignal::new(String::new());
    let stream_session = RwSignal::new(None::<(String, String)>);
    let live_cleanup = RwSignal::new(None::<(String, String)>);
    let busy = RwSignal::new(false);
    let avatar_state = RwSignal::new("idle".to_owned());
    let mouth_pulse = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let status_text = RwSignal::new("Loading agent configuration".to_owned());

    spawn_local(async move {
        match api::<AyraDevelopmentStatus>("GET", "/api/development/ayra/status", None, None).await {
            Ok((_, value)) => {
                let active = provider_value(&value.default_active_provider).to_owned();
                provider.set(active.clone());
                if let Some(storage) = web_sys::window().and_then(|window| window.local_storage().ok().flatten()) {
                    let _ = storage.set_item("ayra_llm_provider", &active);
                }
                if let Some(url) = value.default_image_url.clone() { image_url.set(url); }
                status_text.set(format!(
                    "{} · D-ID {}",
                    value.providers.ollama.status,
                    value.avatar.did.status
                ));
                runtime.set(Some(value));
            }
            Err(message) => {
                status_text.set("Configuration unavailable".to_owned());
                error.set(message);
            }
        }
    });

    let send_message = std::rc::Rc::new(move || {
        if busy.get() { return; }
        if mode.get() == "live_webrtc" && stream_session.get().is_none() {
            error.set("Start the live stream before sending a message.".to_owned());
            return;
        }
        let text = message.get().trim().to_owned();
        if text.is_empty() { return; }
        if mode.get() != "live_webrtc" { prime_audio_context(error); }
        let accent_selection = accent.get();
        busy.set(true);
        avatar_state.set("thinking".to_owned());
        error.set(String::new());
        status_text.set("Ayra is thinking".to_owned());
        let request = AgentChatRequest {
            message: text.clone(),
            history: history.get(),
            project_id: selected_project_id(),
            provider: Some(provider_from_value(&provider.get())),
            model: if model.get().trim().is_empty() { None } else { Some(model.get().trim().to_owned()) },
            blazer: Some(blazer_from_value(&blazer.get())),
            hairstyle: Some(hairstyle_from_value(&hairstyle.get())),
            impression: Some(impression_from_value(&impression.get())),
            accent: accent_override(&accent_selection),
            mode: Some(if mode.get() == "live_webrtc" { AvatarMode::LiveWebRtc } else { AvatarMode::TalkClip }),
        };
        let body = match serde_json::to_string(&request) {
            Ok(body) => body,
            Err(_) => {
                error.set("Message could not be prepared.".to_owned());
                avatar_state.set("idle".to_owned());
                busy.set(false);
                return;
            }
        };
        let token = csrf.get();
        let chat_history = history;
        let current_mode = mode.get();
        let current_stream = stream_session.get();
        spawn_local(async move {
            match api::<AgentChatResponse>("POST", "/api/chat", Some(&body), Some(&token)).await {
                Ok((_, response)) => {
                    let task_queued = response.task_id.is_some();
                    active_accent.set(response.accent);
                    let speaking_context = text.clone();
                    let mut turns = chat_history.get();
                    turns.push(AgentChatTurn { role: ChatRole::User, content: text });
                    turns.push(AgentChatTurn { role: ChatRole::Assistant, content: response.reply_text.clone() });
                    if turns.len() > 20 { turns.drain(..turns.len() - 20); }
                    chat_history.set(turns);
                    message.set(String::new());
                    if let Some(url) = response.image_url.clone() { image_url.set(url); }

                    if current_mode != "live_webrtc" && response.talk_id.is_none() {
                        let browser_language = accent_speech_language(response.accent);
                        speak_with_kokoro(
                            response.reply_text.clone(),
                            speaking_context,
                            local_tts_language(&response.reply_text,browser_language),
                            token.clone(),
                            avatar_state,
                            "speaking",
                            "idle",
                            mouth_pulse,
                            error,
                        );
                    } else {
                        avatar_state.set("idle".to_owned());
                    }

                    if current_mode == "live_webrtc" {
                        if let Some((stream_id, session_id)) = current_stream {
                            let speak = StreamSpeakRequest {
                                stream_id,
                                session_id,
                                text: response.reply_text,
                                accent: Some(response.accent),
                            };
                            let speak_body = serde_json::to_string(&speak).unwrap_or_default();
                            match api::<serde_json::Value>("POST", "/api/stream/speak", Some(&speak_body), Some(&token)).await {
                                Ok(_) => status_text.set("Speaking on the live stream".to_owned()),
                                Err(message) => error.set(format!("Reply generated, but live speech failed: {message}")),
                            }
                        }
                    } else if let Some(talk_id) = response.talk_id {
                        status_text.set(format!("Avatar clip: {}", response.status));
                        for _ in 0..30 {
                            gloo_timers::future::TimeoutFuture::new(2_000).await;
                            let url = format!("/api/talk-status/{talk_id}");
                            match api::<TalkStatusResponse>("GET", &url, None, None).await {
                                Ok((_, talk)) => {
                                    status_text.set(format!("Avatar clip: {}", talk.status));
                                    if let Some(result) = talk.result_url {
                                        result_video.set(result);
                                        status_text.set("Avatar video ready".to_owned());
                                        break;
                                    }
                                    if matches!(talk.status.as_str(), "error" | "rejected") { break; }
                                }
                                Err(message) => {
                                    error.set(format!("Reply generated, but avatar status failed: {message}"));
                                    break;
                                }
                            }
                        }
                    } else if let Some(message) = response.avatar_error {
                        status_text.set("Text reply ready; avatar unavailable".to_owned());
                        error.set(message);
                    } else {
                        status_text.set("Text reply ready".to_owned());
                    }
                    if task_queued { status_text.set("Task added to the project queue".to_owned()); }
                    busy.set(false);
                }
                Err(message) => {
                    error.set(message);
                    avatar_state.set("idle".to_owned());
                    status_text.set("Reply unavailable".to_owned());
                    busy.set(false);
                }
            }
        });
    });
    let send_from_keyboard = send_message.clone();
    let send_from_button = send_message.clone();

    let cleanup_for_start = live_cleanup;
    let start_live = Callback::new(move |_| {
        if busy.get() || stream_session.get().is_some() { return; }
        busy.set(true);
        error.set(String::new());
        status_text.set("Connecting live avatar".to_owned());
        let request = StreamSessionRequest {
            blazer: Some(blazer_from_value(&blazer.get())),
            hairstyle: Some(hairstyle_from_value(&hairstyle.get())),
        };
        let body = serde_json::to_string(&request).unwrap_or_default();
        let token = csrf.get();
        let current_error = error;
        let cleanup_for_start = cleanup_for_start.clone();
        spawn_local(async move {
            match api::<StreamSessionResponse>("POST", "/api/stream/session", Some(&body), Some(&token)).await {
                Ok((_, session)) => {
                    image_url.set(session.image_url.clone());
                    match start_live_peer(session.clone(), token.clone(), current_error).await {
                        Ok(()) => {
                            let session_ids=(session.stream_id, session.session_id);
                            cleanup_for_start.set(Some(session_ids.clone()));
                            stream_session.set(Some(session_ids));
                            status_text.set("Live avatar connected".to_owned());
                        }
                        Err(message) => {
                            let cleanup = format!("/api/stream/session/{}", session.stream_id);
                            let _ = api::<serde_json::Value>("DELETE", &cleanup, Some("{}"), Some(&token)).await;
                            error.set(message);
                            status_text.set("Live stream unavailable".to_owned());
                        }
                    }
                }
                Err(message) => {
                    error.set(message);
                    status_text.set("Live stream unavailable".to_owned());
                }
            }
            busy.set(false);
        });
    });

    let cleanup_for_stop = live_cleanup;
    let stop_live = Callback::new(move |_| {
        stop_live_peer();
        let session = cleanup_for_stop.get_untracked();
        cleanup_for_stop.set(None);
        stream_session.set(None);
        if let Some((stream_id, _)) = session {
            let token = csrf.get();
            spawn_local(async move {
                let url = format!("/api/stream/session/{stream_id}");
                if let Err(message) = api::<serde_json::Value>("DELETE", &url, Some("{}"), Some(&token)).await {
                    error.set(format!("Local stream stopped; provider cleanup failed: {message}"));
                }
            });
        }
        status_text.set("Live stream stopped".to_owned());
    });

    let cleanup_on_unmount = live_cleanup;
    on_cleanup(move || {
        stop_live_peer();
        let session = cleanup_on_unmount.get_untracked();
        cleanup_on_unmount.set(None);
        if let Some((stream_id, _)) = session {
            let token=csrf.get();
            spawn_local(async move {
                let url=format!("/api/stream/session/{stream_id}");
                let _=api::<serde_json::Value>("DELETE",&url,Some("{}"),Some(&token)).await;
            });
        }
    });

    view! {
        <main class="ayra-agent-page">
            <header class="agent-page-header">
                <a class="agent-back-link" href="/">"← Control Center"</a>
                <div><span class="agent-eyebrow">"AYRA · HUMAN AVATAR AGENT"</span><h1>"A thoughtful reply, in Ayra’s voice."</h1></div>
                <span class="agent-status"><i class="status-dot active"></i>{move || status_text.get()}</span>
            </header>
            <div class="agent-layout">
                <section class="agent-preview-card">
                    <div class="agent-preview-head"><div><span class="agent-eyebrow">"LIVE PRESENCE"</span><h2>"Ayra"</h2></div><span class="agent-mode-chip">{move || if mode.get()=="live_webrtc" {"LIVE WEBRTC"} else {"TALK CLIP"}}</span></div>
                    <div class="agent-portrait-frame">
                        <Show when=move || mode.get()=="live_webrtc" fallback=|| ()>
                            <video id="ayra-live-video" class="agent-video" autoplay=true controls=true playsinline=true aria-label="Ayra live video stream"></video>
                        </Show>
                        <Show when=move || mode.get()!="live_webrtc" fallback=|| ()>
                            <Show when=move || !result_video.get().is_empty() fallback=|| ()>
                                <video class="agent-video" src=move || result_video.get() autoplay=true controls=true playsinline=true aria-label="Ayra talking video"></video>
                            </Show>
                            <Show when=move || result_video.get().is_empty() fallback=|| ()>
                                <Show when=move || !image_url.get().is_empty() fallback=|| ()>
                                    <figure class="ayra-avatar-stage agent-avatar-stage" data-state=move || avatar_state.get().to_ascii_lowercase() data-mouth-pulse=move || if mouth_pulse.get() { "true" } else { "false" } data-mouth-shape="X" data-sprites-enabled="true">
                                        <div class="ayra-avatar-scene">
                                            <img class="agent-portrait ayra-avatar-video" src=move || image_url.get() alt="Ayra avatar portrait"/>
                                        </div>
                                        <span class="ayra-avatar-eye-lid left"></span>
                                        <span class="ayra-avatar-eye-lid right"></span>
                                        <AyraMouthSprite/>
                                    </figure>
                                </Show>
                                <Show when=move || image_url.get().is_empty() fallback=|| ()>
                                    <div class="agent-avatar-placeholder"><span class="agent-placeholder-orbit">"A"</span><strong>"Ayra"</strong><small>"Add a public HTTPS avatar image URL to bring the portrait online."</small></div>
                                </Show>
                            </Show>
                        </Show>
                    </div>
                    <div class="agent-provider-line">
                        <span><i class="status-dot success"></i>{move || format!("LLM · {}", provider.get().replace('_', " ").to_uppercase())}</span>
                        <span>{move || {
                            let selected = accent.get();
                            let voice = if selected == "auto" { accent_value(&active_accent.get()).replace('_', " ").to_uppercase() } else { selected.replace('_', " ").to_uppercase() };
                            format!("VOICE · {voice}")
                        }}</span>
                    </div>
                    <Show when=move || mode.get()=="live_webrtc" fallback=|| ()>
                        <button class="agent-secondary-button" type="button" on:click=move |_| stop_live.run(())>"Stop live stream"</button>
                    </Show>
                </section>

                <section class="agent-control-card">
                    <div class="agent-section-heading"><div><span class="agent-eyebrow">"PERSONALITY & LOOK"</span><h2>"Make it feel natural"</h2></div></div>
                    <div class="agent-control-grid">
                        <label>"Provider"<select aria-label="LLM provider" prop:value=move || provider.get() on:change=move |event| {
                            let selected=event_target_value(&event);
                            let previous=provider.get();
                            let selected_provider=provider_from_value(&selected);
                            let body=match serde_json::to_string(&SetAyraProviderRequest{provider:selected_provider}) {
                                Ok(body)=>body,
                                Err(_)=>{error.set("Provider selection could not be prepared.".to_owned());return;}
                            };
                            let token=csrf.get();
                            provider.set(selected.clone());
                            status_text.set("Saving provider selection".to_owned());
                            spawn_local(async move {
                                match api::<SetAyraProviderResponse>("POST","/api/development/ayra/provider",Some(&body),Some(&token)).await {
                                    Ok((_,saved))=>{
                                        let value=provider_value(&saved.active_provider).to_owned();
                                        provider.set(value.clone());
                                        if let Some(storage)=web_sys::window().and_then(|window|window.local_storage().ok().flatten()){let _=storage.set_item("ayra_llm_provider",&value);}
                                        status_text.set(runtime.get().map(|status|format!("{} · D-ID {}",provider_runtime(&status,saved.active_provider).status,status.avatar.did.status)).unwrap_or_else(||"Provider saved".to_owned()));
                                    }
                                    Err(message)=>{provider.set(previous);error.set(message);}
                                }
                            });
                        }>
                            <option value="ollama" disabled=move || runtime.get().is_some_and(|status| !status.providers.ollama.configured || status.providers.ollama.status=="unavailable")>"Ollama"</option>
                            <option value="gemini" disabled=move || runtime.get().is_some_and(|status| !status.providers.gemini.configured)>"Gemini"</option>
                            <option value="openai" disabled=move || runtime.get().is_some_and(|status| !status.providers.openai.configured)>"OpenAI"</option>
                            <option value="deepseek" disabled=move || runtime.get().is_some_and(|status| !status.providers.deepseek.configured)>"DeepSeek"</option>
                            <option value="groq" disabled=move || runtime.get().is_some_and(|status| !status.providers.groq.configured)>"Groq"</option>
                            <option value="huggingface" disabled=move || runtime.get().is_some_and(|status| !status.providers.huggingface.configured)>"Hugging Face"</option>
                            <option value="openrouter" disabled=move || runtime.get().is_some_and(|status| !status.providers.openrouter.configured)>"OpenRouter"</option>
                            <option value="nvidia" disabled=move || runtime.get().is_some_and(|status| !status.providers.nvidia.configured)>"NVIDIA"</option>
                            <option value="custom_openai_compatible" disabled=move || runtime.get().is_some_and(|status| !status.providers.custom_openai_compatible.configured)>"Custom OpenAI-compatible"</option>
                        </select></label>
                        <label>"Model override"<input aria-label="Model override" placeholder="Use provider default" prop:value=move || model.get() on:input=move |event| model.set(event_target_value(&event))/></label>
                        <label>"Blazer"<select aria-label="Light blazer" prop:value=move || blazer.get() on:change=move |event| blazer.set(event_target_value(&event))>
                            <option value="ivory_silk_blazer">"Ivory silk"</option><option value="champagne_cream_blazer">"Champagne cream"</option><option value="ice_pearl_blazer">"Ice pearl"</option><option value="blush_sand_blazer">"Blush sand"</option><option value="sky_mist_blazer">"Sky mist"</option>
                        </select></label>
                        <label>"Hair"<select aria-label="Bun hairstyle" prop:value=move || hairstyle.get() on:change=move |event| hairstyle.set(event_target_value(&event))>
                            <option value="neat_low_bun">"Neat low bun"</option><option value="soft_chignon_bun">"Soft chignon bun"</option><option value="sleek_high_bun">"Sleek high bun"</option><option value="polished_side_bun">"Polished side bun"</option>
                        </select></label>
                        <label>"Impression"<select aria-label="Impression" prop:value=move || impression.get() on:change=move |event| impression.set(event_target_value(&event))>
                            <option value="friendly_warm">"Friendly warm"</option><option value="charming_eager">"Charming eager"</option><option value="light_witty_banter">"Light witty banter"</option><option value="playful_tease_safe">"Playful, respectful"</option><option value="confident_executive">"Confident executive"</option>
                        </select></label>
                        <label>"Accent"<select aria-label="Accent" prop:value=move || accent.get() on:change=move |event| {
                            let selected = event_target_value(&event);
                            if selected != "auto" { active_accent.set(accent_from_value(&selected)); }
                            accent.set(selected);
                        }>
                            <option value="auto">"Auto detect"</option><option value="neutral_english">"Neutral English"</option><option value="indian_english">"Indian English"</option><option value="american_english">"American English"</option><option value="british_english">"British English"</option><option value="natural_hindi">"Natural Hindi"</option><option value="hinglish_friendly">"Friendly Hinglish"</option>
                        </select></label>
                        <label>"Playback mode"<select aria-label="Avatar playback mode" prop:value=move || mode.get() on:change=move |event| {
                            let value=event_target_value(&event);
                            if value!="live_webrtc" && stream_session.get().is_some() {
                                error.set("Stop the live stream before switching playback modes.".to_owned());
                            } else { mode.set(value); }
                        }><option value="talk_clip">"Talk Clip"</option><option value="live_webrtc">"Live WebRTC"</option></select></label>
                    </div>
                    <div class="agent-provider-status">
                        <Show when=move || runtime.get().is_some() fallback=|| view! { <span>"Checking provider configuration…"</span> }>
                            {move || runtime.get().map(|value| {
                                let active = provider_runtime(&value,provider_from_value(&provider.get()));
                                match active.status.as_str() {
                                    "connected" => view!{<span class="agent-ready"><i class="status-dot success"></i>"Provider connected"</span>}.into_any(),
                                    "configured" => view!{<span class="agent-ready"><i class="status-dot success"></i>"Provider configured"</span>}.into_any(),
                                    _ => view!{<span class="agent-missing"><i class="status-dot error"></i>"Provider unavailable or not configured on the server"</span>}.into_any(),
                                }
                            })}
                        </Show>
                        <span>{move || runtime.get().map(|value| {
                            if !value.look_generation_available {"Looks need D-ID or Ideogram configuration"}
                            else if mode.get()=="live_webrtc" {
                                if value.avatar.did.configured && value.image_configured {"D-ID stream configured"} else {"D-ID stream or avatar image unavailable"}
                            } else if value.image_configured {
                                if value.avatar.did.configured {"Avatar image and D-ID configured"} else {"Avatar image configured · D-ID unavailable"}
                            } else {"Add a public HTTPS avatar image URL"}
                        }).unwrap_or("Status unavailable")}</span>
                    </div>
                    <div class="agent-chat-log" role="log" aria-live="polite">
                        {move || if history.get().is_empty() {
                            view!{<div class="agent-empty-chat"><span>"Your conversation starts here."</span><small>"Replies use the selected provider and real session context."</small></div>}.into_any()
                        } else {
                            history.get().into_iter().map(|turn| {
                                let (class, label) = match turn.role { ChatRole::User => ("agent-message user", "YOU"), ChatRole::Assistant => ("agent-message ayra", "AYRA") };
                                view!{<article class=class><small>{label}</small><p>{turn.content}</p></article>}
                            }).collect_view().into_any()
                        }}
                    </div>
                    <div class="agent-compose">
                        <textarea aria-label="Message Ayra" placeholder="Talk to Ayra naturally…" prop:value=move || message.get() on:input=move |event| message.set(event_target_value(&event)) on:keydown=move |event| {
                            if event.key()=="Enter" && !event.shift_key() { event.prevent_default(); send_from_keyboard(); }
                        }></textarea>
                        <div class="agent-compose-actions">
                            <span>"Replies are generated by the selected model."</span>
                            <Show when=move || mode.get()=="live_webrtc" fallback=|| ()>
                                <button type="button" class="agent-secondary-button" disabled=move || busy.get() on:click=move |_| start_live.run(())>"Start live"</button>
                            </Show>
                            <button type="button" class="agent-send-button" disabled=move || busy.get() on:click=move |_| send_from_button()>{move || if busy.get() {"Working…"} else {"Send"}}</button>
                        </div>
                    </div>
                    <Show when=move || !error.get().is_empty() fallback=|| ()>
                        <p class="agent-error" role="alert">{move || error.get()}</p>
                    </Show>
                </section>
            </div>
        </main>
    }
}

fn provider_value(provider: &LlmProvider) -> &'static str {
    match provider {
        LlmProvider::Gemini => "gemini",
        LlmProvider::OpenAi => "openai",
        LlmProvider::Ollama => "ollama",
        LlmProvider::CustomOpenAiCompatible => "custom_openai_compatible",
        LlmProvider::Groq => "groq",
        LlmProvider::DeepSeek => "deepseek",
        LlmProvider::HuggingFace => "huggingface",
        LlmProvider::OpenRouter => "openrouter",
        LlmProvider::Nvidia => "nvidia",
    }
}

fn provider_from_value(value: &str) -> LlmProvider {
    match value {
        "gemini" => LlmProvider::Gemini,
        "openai" => LlmProvider::OpenAi,
        "ollama" => LlmProvider::Ollama,
        "custom_openai_compatible" => LlmProvider::CustomOpenAiCompatible,
        "groq" => LlmProvider::Groq,
        "deepseek" => LlmProvider::DeepSeek,
        "huggingface" => LlmProvider::HuggingFace,
        "openrouter" => LlmProvider::OpenRouter,
        "nvidia" => LlmProvider::Nvidia,
        _ => LlmProvider::Ollama,
    }
}

fn blazer_from_value(value: &str) -> BlazerPreset {
    match value {
        "champagne_cream_blazer" => BlazerPreset::ChampagneCreamBlazer,
        "ice_pearl_blazer" => BlazerPreset::IcePearlBlazer,
        "blush_sand_blazer" => BlazerPreset::BlushSandBlazer,
        "sky_mist_blazer" => BlazerPreset::SkyMistBlazer,
        _ => BlazerPreset::IvorySilkBlazer,
    }
}

fn hairstyle_from_value(value: &str) -> BunHairstyle {
    match value {
        "soft_chignon_bun" => BunHairstyle::SoftChignonBun,
        "sleek_high_bun" => BunHairstyle::SleekHighBun,
        "polished_side_bun" => BunHairstyle::PolishedSideBun,
        _ => BunHairstyle::NeatLowBun,
    }
}

fn impression_from_value(value: &str) -> Impression {
    match value {
        "charming_eager" => Impression::CharmingEager,
        "light_witty_banter" => Impression::LightWittyBanter,
        "playful_tease_safe" => Impression::PlayfulTeaseSafe,
        "confident_executive" => Impression::ConfidentExecutive,
        _ => Impression::FriendlyWarm,
    }
}

fn accent_from_value(value: &str) -> AccentStyle {
    match value {
        "indian_english" => AccentStyle::IndianEnglish,
        "american_english" => AccentStyle::AmericanEnglish,
        "british_english" => AccentStyle::BritishEnglish,
        "natural_hindi" => AccentStyle::NaturalHindi,
        "hinglish_friendly" => AccentStyle::HinglishFriendly,
        _ => AccentStyle::NeutralEnglish,
    }
}

fn accent_override(value: &str) -> Option<AccentStyle> {
    (value != "auto").then(|| accent_from_value(value))
}

fn accent_speech_language(accent: AccentStyle) -> &'static str {
    match accent {
        AccentStyle::IndianEnglish | AccentStyle::HinglishFriendly => "en-IN",
        AccentStyle::AmericanEnglish => "en-US",
        AccentStyle::BritishEnglish => "en-GB",
        AccentStyle::NaturalHindi => "hi-IN",
        AccentStyle::NeutralEnglish => "en-US",
    }
}

fn accent_value(accent: &AccentStyle) -> &'static str {
    match accent {
        AccentStyle::NeutralEnglish => "neutral_english",
        AccentStyle::IndianEnglish => "indian_english",
        AccentStyle::AmericanEnglish => "american_english",
        AccentStyle::BritishEnglish => "british_english",
        AccentStyle::NaturalHindi => "natural_hindi",
        AccentStyle::HinglishFriendly => "hinglish_friendly",
    }
}

fn provider_runtime(status: &AyraDevelopmentStatus, provider: LlmProvider) -> &ProviderRuntimeStatus {
    match provider {
        LlmProvider::Ollama => &status.providers.ollama,
        LlmProvider::Gemini => &status.providers.gemini,
        LlmProvider::OpenAi => &status.providers.openai,
        LlmProvider::DeepSeek => &status.providers.deepseek,
        LlmProvider::Groq => &status.providers.groq,
        LlmProvider::HuggingFace => &status.providers.huggingface,
        LlmProvider::OpenRouter => &status.providers.openrouter,
        LlmProvider::Nvidia => &status.providers.nvidia,
        LlmProvider::CustomOpenAiCompatible => &status.providers.custom_openai_compatible,
    }
}

fn selected_project_id() -> Option<String> {
    web_sys::window()
        .and_then(|window| window.local_storage().ok().flatten())
        .and_then(|storage| storage.get_item("ayra_selected_project").ok().flatten())
        .filter(|project_id| !project_id.is_empty())
}

#[component]
fn Placeholder(path:String)->impl IntoView{
    let label=match path.as_str(){"/development"=>"Development #3","/factory"=>"Factory","/marketplace"=>"Marketplace","/reseller"=>"Reseller","/franchise"=>"Franchise","/client"=>"Client","/leads"=>"Leads","/support"=>"Support","/settings"=>"Settings","/seo"=>"SEO",_=>"Module"};
    view!{<div class="page"><div class="placeholder"><span class="eyebrow">"HONEST PLACEHOLDER"</span><h2>{label}</h2><p>"This module is not implemented yet. No sample data or fake status is shown."</p></div></div>}
}

fn load_tenant_portal(
    dashboard: RwSignal<Option<TenantDashboardResponse>>,
    error: RwSignal<String>,
) {
    spawn_local(async move {
        match api::<TenantDashboardResponse>("GET", "/api/tenant/dashboard", None, None).await {
            Ok((_, value)) => {
                dashboard.set(Some(value));
                error.set(String::new());
            }
            Err(message) => error.set(message),
        }
    });
}

#[derive(Clone)]
struct FranchiseKeyRow {
    id: String,
    label: String,
}

#[derive(Clone)]
struct FranchiseFileRow {
    id: String,
    filename: String,
    size_bytes: i64,
}

#[derive(Clone)]
struct FranchiseDeviceRow {
    id: String,
    status: String,
    entitlement: String,
}

#[derive(Clone)]
struct FranchiseShareTargetRow {
    id: String,
    email: String,
    role: String,
    tenant_id: String,
}

#[component]
fn FranchiseKeyRowView(
    key: FranchiseKeyRow,
    csrf: RwSignal<String>,
    keys: RwSignal<Vec<FranchiseKeyRow>>,
    notice: RwSignal<String>,
    error: RwSignal<String>,
) -> impl IntoView {
    let revealed = RwSignal::new(None::<String>);
    let reveal_id = key.id.clone();
    let delete_id = key.id;
    view! {
        <div class="record-row">
            <strong>{key.label}</strong>
            <code>{move || revealed.get().unwrap_or_else(|| "••••••".to_owned())}</code>
            <button type="button" class="secondary-button" on:click=move |_| {
                let id = reveal_id.clone();
                if revealed.get().is_some() {
                    revealed.set(None);
                    return;
                }
                let confirmed = web_sys::window()
                    .is_some_and(|window| window.confirm_with_message("Reveal this secret key?").unwrap_or(false));
                if !confirmed {
                    return;
                }
                let token = csrf.get();
                spawn_local(async move {
                    match api::<serde_json::Value>(
                        "GET",
                        &format!("/api/franchise/keys/{id}/reveal"),
                        None,
                        Some(&token),
                    )
                    .await
                    {
                        Ok((_, value)) => match value.get("value").and_then(|value| value.as_str()) {
                            Some(secret) => {
                                revealed.set(Some(secret.to_owned()));
                                notice.set("Key revealed. Hide it when finished.".to_owned());
                            }
                            None => error.set("Key reveal response did not contain a value.".to_owned()),
                        },
                        Err(message) => error.set(message),
                    }
                });
            }>
                {move || if revealed.get().is_some() { "Hide" } else { "Show" }}
            </button>
            <Show when=move || revealed.get().is_some() fallback=|| ()>
                <button type="button" class="secondary-button" on:click=move |_| {
                    let Some(secret) = revealed.get() else {
                        return;
                    };
                    let Some(window) = web_sys::window() else {
                        error.set("Clipboard is unavailable.".to_owned());
                        return;
                    };
                    let result = window.navigator().clipboard().write_text(&secret);
                    spawn_local(async move {
                        match JsFuture::from(result).await {
                            Ok(_) => notice.set("Key copied to clipboard.".to_owned()),
                            Err(_) => error.set("Could not copy key to clipboard.".to_owned()),
                        }
                    });
                }>
                    "Copy"
                </button>
            </Show>
            <button type="button" class="secondary-button" on:click=move |_| {
                let confirmed = web_sys::window()
                    .is_some_and(|window| window.confirm_with_message("Delete this key? This cannot be undone.").unwrap_or(false));
                if !confirmed {
                    return;
                }
                let id = delete_id.clone();
                let token = csrf.get();
                spawn_local(async move {
                    match api::<serde_json::Value>(
                        "DELETE",
                        &format!("/api/franchise/keys/{id}"),
                        None,
                        Some(&token),
                    )
                    .await
                    {
                        Ok(_) => {
                            revealed.set(None);
                            notice.set("Key deleted.".to_owned());
                            match api::<serde_json::Value>("GET", "/api/franchise/keys", None, None).await {
                                Ok((_, value)) => {
                                    let rows = value.get("keys").and_then(|value| value.as_array())
                                        .map(|items| items.iter().filter_map(|item| Some(FranchiseKeyRow {
                                            id: item.get("id")?.as_str()?.to_owned(),
                                            label: item.get("label")?.as_str()?.to_owned(),
                                        })).collect())
                                        .unwrap_or_default();
                                    keys.set(rows);
                                }
                                Err(message) => error.set(message),
                            }
                        }
                        Err(message) => error.set(message),
                    }
                });
            }>
                "Delete"
            </button>
        </div>
    }
}

#[component]
fn FranchiseOperations(csrf: RwSignal<String>) -> impl IntoView {
    let files = RwSignal::new(Vec::<FranchiseFileRow>::new());
    let keys = RwSignal::new(Vec::<FranchiseKeyRow>::new());
    let devices = RwSignal::new(Vec::<FranchiseDeviceRow>::new());
    let share_targets = RwSignal::new(Vec::<FranchiseShareTargetRow>::new());
    let notice = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());
    let file_name = RwSignal::new(String::new());
    let file_text = RwSignal::new(String::new());
    let share_target = RwSignal::new(String::new());
    let key_label = RwSignal::new(String::new());
    let key_value = RwSignal::new(String::new());
    let pairing_code = RwSignal::new(String::new());

    let refresh = move || {
        spawn_local(async move {
            match api::<serde_json::Value>("GET", "/api/franchise/files", None, None).await {
                Ok((_, value)) => {
                    let rows = value.get("files").and_then(|v| v.as_array()).map(|items| items.iter().filter_map(|item| Some(FranchiseFileRow {
                        id: item.get("id")?.as_str()?.to_owned(),
                        filename: item.get("filename")?.as_str()?.to_owned(),
                        size_bytes: item.get("size_bytes").and_then(|v| v.as_i64()).unwrap_or(0),
                    })).collect()).unwrap_or_default();
                    files.set(rows);
                }
                Err(message) => error.set(message),
            }
            match api::<serde_json::Value>("GET", "/api/franchise/keys", None, None).await {
                Ok((_, value)) => {
                    let rows = value.get("keys").and_then(|v| v.as_array()).map(|items| items.iter().filter_map(|item| Some(FranchiseKeyRow {
                        id: item.get("id")?.as_str()?.to_owned(),
                        label: item.get("label")?.as_str()?.to_owned(),
                    })).collect()).unwrap_or_default();
                    keys.set(rows);
                }
                Err(message) => error.set(message),
            }
            match api::<serde_json::Value>("GET", "/api/franchise/devices", None, None).await {
                Ok((_, value)) => {
                    let rows = value.get("devices").and_then(|v| v.as_array()).map(|items| items.iter().filter_map(|item| Some(FranchiseDeviceRow {
                        id: item.get("id")?.as_str()?.to_owned(),
                        status: item.get("status")?.as_str()?.to_owned(),
                        entitlement: item.get("entitlement")?.as_str()?.to_owned(),
                    })).collect()).unwrap_or_default();
                    devices.set(rows);
                }
                Err(message) => error.set(message),
            }
            match api::<serde_json::Value>("GET", "/api/franchise/share-targets", None, None).await {
                Ok((_, value)) => {
                    let rows = value.get("users").and_then(|v| v.as_array()).map(|items| items.iter().filter_map(|item| Some(FranchiseShareTargetRow {
                        id: item.get("id")?.as_str()?.to_owned(),
                        email: item.get("email")?.as_str()?.to_owned(),
                        role: item.get("role")?.as_str().unwrap_or("user").to_owned(),
                        tenant_id: item.get("tenant_id")?.as_str()?.to_owned(),
                    })).collect()).unwrap_or_default();
                    share_targets.set(rows);
                }
                Err(message) => error.set(message),
            }
        });
    };
    refresh();

    let upload = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let filename = file_name.get();
        let content = file_text.get();
        let body = serde_json::json!({
            "filename": filename,
            "mime_type": "text/plain",
            "content_base64": BASE64.encode(content.as_bytes())
        }).to_string();
        let token = csrf.get();
        spawn_local(async move {
            match api::<serde_json::Value>("POST", "/api/franchise/files", Some(&body), Some(&token)).await {
                Ok(_) => { notice.set("File uploaded.".to_owned()); file_name.set(String::new()); file_text.set(String::new()); refresh(); }
                Err(message) => error.set(message),
            }
        });
    };
    let add_key = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let body = serde_json::json!({"label": key_label.get(), "value": key_value.get()}).to_string();
        let token = csrf.get();
        spawn_local(async move {
            match api::<serde_json::Value>("POST", "/api/franchise/keys", Some(&body), Some(&token)).await {
                Ok(_) => { notice.set("Key stored in encrypted vault.".to_owned()); key_label.set(String::new()); key_value.set(String::new()); refresh(); }
                Err(message) => error.set(message),
            }
        });
    };
    let create_pairing = move |_| {
        let token = csrf.get();
        spawn_local(async move {
            match api::<serde_json::Value>("POST", "/api/devices/pairing-codes", Some("{}"), Some(&token)).await {
                Ok((_, value)) => {
                    if let Some(code) = value.get("user_code").and_then(|v| v.as_str()) {
                        pairing_code.set(code.to_owned());
                        notice.set("Pairing code created (valid for 10 minutes).".to_owned());
                    } else { error.set("Pairing code response missing user code.".to_owned()); }
                }
                Err(message) => error.set(message),
            }
        });
    };
    let approve_pairing = move |_| {
        let body = serde_json::json!({"user_code": pairing_code.get()}).to_string();
        let token = csrf.get();
        spawn_local(async move {
            match api::<serde_json::Value>("POST", "/api/franchise/device-pairings/approve", Some(&body), Some(&token)).await {
                Ok(_) => { notice.set("Pairing code approved.".to_owned()); pairing_code.set(String::new()); refresh(); }
                Err(message) => error.set(message),
            }
        });
    };

    view! {
        <div class="franchise-feature-grid">
            <p class="dashboard-error" role="alert">{move || error.get()}</p>
            <p class="dev-notice" role="status">{move || notice.get()}</p>
            <article class="panel-card">
                <h3>"Files"</h3>
                <form class="stack-form" on:submit=upload>
                    <label><span>"Filename"</span><input prop:value=move || file_name.get() on:input=move |event| file_name.set(event_target_value(&event)) required maxlength="255"/></label>
                    <label><span>"Text content"</span><textarea prop:value=move || file_text.get() on:input=move |event| file_text.set(event_target_value(&event)) required></textarea></label>
                    <button class="primary-button">"Upload file"</button>
                </form>
                <label><span>"Share target"</span>
                    <select prop:value=move || share_target.get() on:change=move |event| share_target.set(event_target_value(&event))>
                        <option value="">"Select owner, manager or client"</option>
                        {move || share_targets.get().into_iter().map(|target| {
                            let id=target.id.clone();
                            view! { <option value={id}>{format!("{} · {}", target.email, target.role)}</option> }
                        }).collect_view()}
                    </select>
                </label>
                {move || files.get().into_iter().map(|file| {
                    let download_id=file.id.clone();
                    let share_id=file.id.clone();
                    let revoke_share_id=file.id.clone();
                    let share_tenant=share_target;
                    let csrf_download=csrf;
                    view! {
                        <div class="record-row franchise-file-row">
                            <strong>{file.filename}</strong><span>{format!("{} bytes", file.size_bytes)}</span>
                            <button type="button" class="secondary-button" on:click=move |_| {
                                let id=download_id.clone(); let token=csrf_download.get();
                                spawn_local(async move { match api::<serde_json::Value>("GET",&format!("/api/franchise/files/{id}/download"),None,Some(&token)).await {
                                    Ok((_, value)) => {
                                        let name=value.get("filename").and_then(|v|v.as_str()).unwrap_or("file");
                                        let mime=value.get("mime_type").and_then(|v|v.as_str()).unwrap_or("application/octet-stream");
                                        let content=value.get("content_base64").and_then(|v|v.as_str()).unwrap_or_default();
                                        match trigger_franchise_download(name,mime,content) {
                                            Ok(()) => notice.set(format!("Downloaded {name}.")),
                                            Err(message) => error.set(message),
                                        }
                                    }
                                    Err(message)=>error.set(message),
                                }});
                            }>"Download"</button>
                            <button type="button" class="secondary-button" on:click=move |_| {
                                let id=share_id.clone(); let target=share_tenant.get(); let token=csrf_download.get();
                                let target_user=share_targets.get().into_iter().find(|candidate| candidate.id==target);
                                let Some(target_user)=target_user else {
                                    error.set("Select a valid share target first.".to_owned());
                                    return;
                                };
                                let body=serde_json::json!({"target_tenant_id":target_user.tenant_id,"target_user_id":target_user.id,"permission":"view"}).to_string();
                                spawn_local(async move { match api::<serde_json::Value>("POST",&format!("/api/franchise/files/{id}/share"),Some(&body),Some(&token)).await { Ok(_)=>notice.set("File shared.".to_owned()), Err(message)=>error.set(message) }});
                            }>"Share view"</button>
                            <button type="button" class="danger-button" on:click=move |_| {
                                let id=revoke_share_id.clone(); let token=csrf_download.get();
                                spawn_local(async move { match api::<serde_json::Value>("POST",&format!("/api/franchise/files/{id}/shares/revoke"),Some("{}"),Some(&token)).await { Ok(_)=>notice.set("File shares revoked.".to_owned()), Err(message)=>error.set(message) }});
                            }>"Revoke shares"</button>
                        </div>
                    }
                }).collect_view()}
            </article>
            <article class="panel-card">
                <h3>"Keys"</h3>
                <form class="stack-form" on:submit=add_key>
                    <label><span>"Key name"</span><input prop:value=move || key_label.get() on:input=move |event| key_label.set(event_target_value(&event)) required maxlength="200"/></label>
                    <label><span>"Key value"</span><input type="password" prop:value=move || key_value.get() on:input=move |event| key_value.set(event_target_value(&event)) required maxlength="4096"/></label>
                    <button class="primary-button">"Store key"</button>
                </form>
                {move || keys.get().into_iter().map(|key| view! {
                    <FranchiseKeyRowView key=key csrf=csrf keys=keys notice=notice error=error/>
                }).collect_view()}
            </article>
            <article class="panel-card">
                <h3>"Devices & Pairing"</h3>
                <div class="button-row">
                    <button type="button" class="secondary-button" on:click=create_pairing>"Create pairing code"</button>
                    <button type="button" class="primary-button" on:click=approve_pairing>"Approve code"</button>
                </div>
                {move || if pairing_code.get().is_empty() { ().into_any() } else { view! { <div class="pairing-code" role="status"><strong>"Pairing code: "</strong><code>{pairing_code.get()}</code></div> }.into_any() }}
                {move || devices.get().into_iter().map(|device| {
                    let id=device.id.clone(); let pause_id=id.clone(); let resume_id=id.clone(); let revoke_id=id.clone(); let csrf_device=csrf;
                    view! { <div class="record-row"><strong>{device.id}</strong><span>{device.status.clone()}</span><small>{device.entitlement}</small>
                        {if device.status=="active" { view! { <button type="button" class="secondary-button" on:click=move |_| { let id=pause_id.clone(); let token=csrf_device.get(); spawn_local(async move { let _=api::<serde_json::Value>("POST",&format!("/api/franchise/devices/{id}/pause"),Some("{}"),Some(&token)).await;refresh();}); }>"Pause"</button> }.into_any() } else { ().into_any() }}
                        {if device.status=="paused" { view! { <button type="button" class="secondary-button" on:click=move |_| { let id=resume_id.clone(); let token=csrf_device.get(); spawn_local(async move { let _=api::<serde_json::Value>("POST",&format!("/api/franchise/devices/{id}/resume"),Some("{}"),Some(&token)).await;refresh();}); }>"Resume"</button> }.into_any() } else { ().into_any() }}
                        {if device.status!="revoked" { view! { <button type="button" class="danger-button" on:click=move |_| { let id=revoke_id.clone(); let token=csrf_device.get(); spawn_local(async move { let _=api::<serde_json::Value>("POST",&format!("/api/franchise/devices/{id}/revoke"),Some("{}"),Some(&token)).await;refresh();}); }>"Revoke"</button> }.into_any() } else { ().into_any() }}
                    </div> }
                }).collect_view()}
            </article>
        </div>
    }
}

#[component]
fn TenantPortal(csrf: RwSignal<String>, actor: AuthUser) -> impl IntoView {
    let dashboard = RwSignal::new(None::<TenantDashboardResponse>);
    let error = RwSignal::new(String::new());
    let client_name = RwSignal::new(String::new());
    let client_email = RwSignal::new(String::new());
    let client_password = RwSignal::new(String::new());
    let project_name = RwSignal::new(String::new());
    let selected_project = RwSignal::new(String::new());
    let task_title = RwSignal::new(String::new());
    let notice = RwSignal::new(String::new());
    load_tenant_portal(dashboard, error);

    let create_client = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let body = serde_json::to_string(&CreateTenantClientRequest {
            name: client_name.get(),
            owner_email: client_email.get(),
            password: client_password.get(),
        }).unwrap();
    let is_franchise_manager = actor.role == "franchise_manager";
        let token = csrf.get();
        spawn_local(async move {
            match api::<TenantEntry>("POST", "/api/tenant/clients", Some(&body), Some(&token)).await {
                Ok(_) => {
                    client_name.set(String::new());
                    client_email.set(String::new());
                    client_password.set(String::new());
                    notice.set("Client account created.".to_owned());
                    load_tenant_portal(dashboard, error);
                }
                Err(message) => error.set(message),
            }
        });
    };
    let create_project = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let body = serde_json::to_string(&CreateTenantProjectRequest { name: project_name.get() }).unwrap();
        let token = csrf.get();
        spawn_local(async move {
            match api::<DevelopmentProjectEntry>("POST", "/api/tenant/projects", Some(&body), Some(&token)).await {
                Ok((_, project)) => {
                    project_name.set(String::new());
                    selected_project.set(project.id);
                    notice.set("Project created.".to_owned());
                    load_tenant_portal(dashboard, error);
                }
                Err(message) => error.set(message),
            }
        });
    };
    let create_task = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let body = serde_json::to_string(&CreateTenantTaskRequest {
            project_id: selected_project.get(),
            title: task_title.get(),
            description: None,
        }).unwrap();
        let token = csrf.get();
        spawn_local(async move {
            match api::<DevelopmentTaskEntry>("POST", "/api/tenant/tasks", Some(&body), Some(&token)).await {
                Ok(_) => {
                    task_title.set(String::new());
                    notice.set("Task queued for AYRA.".to_owned());
                    load_tenant_portal(dashboard, error);
                }
                Err(message) => error.set(message),
            }
        });
    };

    view! {
        <main class="dashboard-content">
            <div class="page">
                <div class="page-heading">
                    <div>
                        <strong class="tenant-brand">"SOFTWARE VALA"</strong>
                        <span class="eyebrow">"TENANT WORKSPACE"</span>
                        <h2>{move || dashboard.get().map(|value| value.tenant.name).unwrap_or_else(|| "Loading tenant…".to_owned())}</h2>
                        <p>{format!("Signed in as {} · {}", actor.email, actor.role)}</p>
                    </div>
                </div>
                {if matches!(actor.role.as_str(), "franchise" | "franchise_manager") { view! {
                    <nav class="franchise-home-nav" aria-label="Franchise navigation">
                        <a class="secondary-button" href="/franchise" aria-current="page">"Franchise Home"</a>
                    </nav>
                }.into_any() } else { ().into_any() }}
                {if matches!(actor.role.as_str(), "reseller" | "franchise") { view! { <a class="secondary-button tenant-influencer-link" href="/influencers">"Influencer Management"</a> }.into_any() } else { ().into_any() }}
                <p class="dashboard-error" role="alert">{move || error.get()}</p>
                <p class="dev-notice" role="status">{move || notice.get()}</p>
                <Show when=move || dashboard.get().is_some() fallback=|| ()>
                    <div class="content-grid">
                        <article class="panel-card">
                            <h3>"Tenant overview"</h3>
                            {move || dashboard.get().map(|value| view! {
                                <div class="record-row"><strong>"Tenant type"</strong><span>{value.tenant.tenant_type.clone()}</span></div>
                                <div class="record-row"><strong>"Status"</strong><span>{value.tenant.status.clone()}</span></div>
                                <div class="record-row"><strong>"Client accounts"</strong><span>{value.children.len()}</span></div>
                                <div class="record-row"><strong>"Projects"</strong><span>{value.projects.len()}</span></div>
                                <div class="record-row"><strong>"Tasks"</strong><span>{value.tasks.len()}</span></div>
                            })}
                        </article>
                        <article class="panel-card">
                            <h3>"Create project"</h3>
                            <form class="stack-form" on:submit=create_project>
                                <label><span>"Project name"</span><input prop:value=move || project_name.get() on:input=move |event| project_name.set(event_target_value(&event)) required/></label>
                                <button class="primary-button">"Create project"</button>
                            </form>
                            <Show when=move || !is_franchise_manager && dashboard.get().as_ref().is_some_and(|value| value.tenant.tenant_type != "client") fallback=|| ()>
                                <h3>"Create client account"</h3>
                                <form class="stack-form" on:submit=create_client>
                                    <label><span>"Client name"</span><input prop:value=move || client_name.get() on:input=move |event| client_name.set(event_target_value(&event)) required/></label>
                                    <label><span>"Owner email"</span><input type="email" prop:value=move || client_email.get() on:input=move |event| client_email.set(event_target_value(&event)) required/></label>
                                    <label><span>"Temporary password (12+ characters)"</span><input type="password" minlength="12" prop:value=move || client_password.get() on:input=move |event| client_password.set(event_target_value(&event)) required/></label>
                                    <button class="primary-button">"Create client"</button>
                                </form>
                            </Show>
                        </article>
                    </div>
                    <article class="panel-card">
                        <h3>"Queue AYRA task"</h3>
                        <form class="stack-form" on:submit=create_task>
                            <label><span>"Project"</span>
                                <select prop:value=move || selected_project.get() on:change=move |event| selected_project.set(event_target_value(&event)) required>
                                    <option value="">"Select project"</option>
                                    {move || dashboard.get().into_iter().flat_map(|value| value.projects).map(|project| view! {
                                        <option value={project.id.clone()}>{project.name}</option>
                                    }).collect_view()}
                                </select>
                            </label>
                            <label><span>"Task"</span><input prop:value=move || task_title.get() on:input=move |event| task_title.set(event_target_value(&event)) required/></label>
                            <button class="primary-button">"Queue task"</button>
                        </form>
                    </article>
                    <div class="content-grid">
                        <article class="panel-card">
                            <h3>"Projects"</h3>
                            {move || dashboard.get().map(|value| value.projects.into_iter().map(|project| view! {
                                <div class="record-row"><strong>{project.name}</strong><span>{project.status}</span></div>
                            }).collect_view())}
                        </article>
                        <article class="panel-card">
                            <h3>"Client accounts"</h3>
                            {move || dashboard.get().map(|value| value.children.into_iter().map(|tenant| view! {
                                <div class="record-row"><strong>{tenant.name}</strong><span>{tenant.status}</span><small>{tenant.owner_email}</small></div>
                            }).collect_view())}
                        </article>
                    </div>
                    <article class="panel-card">
                        <h3>"Recent task activity"</h3>
                        {move || dashboard.get().map(|value| value.tasks.into_iter().map(|task| {
                            let status_class = task_status_class(&task.status).to_owned();
                            view! {
                                <div class="record-row">
                                    <strong>{task.title}</strong>
                                    <span class={format!("task-status-badge {status_class}")}>{task.status}</span>
                                    <small>{format!("{} · retries {}", task.project_name, task.retries)}</small>
                                    {task.note.map(|note| view! { <small>{note}</small> })}
                                </div>
                            }
                        }).collect_view())}
                    </article>
                    {if matches!(actor.role.as_str(), "franchise" | "franchise_manager") { view! { <FranchiseOperations csrf/> }.into_any() } else { ().into_any() }}
                </Show>
            </div>
        </main>
    }
}

fn load_factory(
    overview: RwSignal<Option<FactoryOverviewResponse>>,
    projects: RwSignal<Vec<DevelopmentProjectEntry>>,
    error: RwSignal<String>,
) {
    spawn_local(async move {
        let result = api::<FactoryOverviewResponse>("GET", "/api/factory/overview", None, None).await;
        match result {
            Ok((_, value)) => {
                overview.set(Some(value));
                match api::<Vec<DevelopmentProjectEntry>>("GET", "/api/development/projects", None, None).await {
                    Ok((_, value)) => projects.set(value),
                    Err(message) => error.set(message),
                }
            }
            Err(message) => error.set(message),
        }
    });
}

fn load_factory_pipelines(
    pipelines: RwSignal<Option<FactoryPipelineOverview>>,
    error: RwSignal<String>,
) {
    spawn_local(async move {
        match api::<FactoryPipelineOverview>(
            "GET",
            "/api/development/factory/pipelines",
            None,
            None,
        )
        .await
        {
            Ok((_, value)) => pipelines.set(Some(value)),
            Err(message) => error.set(message),
        }
    });
}

#[component]
fn FactoryPage(csrf: RwSignal<String>) -> impl IntoView {
    let overview = RwSignal::new(None::<FactoryOverviewResponse>);
    let pipelines = RwSignal::new(None::<FactoryPipelineOverview>);
    let projects = RwSignal::new(Vec::<DevelopmentProjectEntry>::new());
    let selected_project = RwSignal::new(String::new());
    let selected_template = RwSignal::new("hello_pipeline".to_owned());
    let title = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());
    let notice = RwSignal::new(String::new());
    load_factory(overview, projects, error);
    load_factory_pipelines(pipelines, error);
    let queue_task = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let project_id = selected_project.get();
        let body = serde_json::to_string(&CreateDevelopmentTaskRequest { title: title.get(), description: None }).unwrap();
        let token = csrf.get();
        spawn_local(async move {
            let url = format!("/api/development/projects/{project_id}/tasks");
            match api::<DevelopmentTaskEntry>("POST", &url, Some(&body), Some(&token)).await {
                Ok(_) => {
                    title.set(String::new());
                    notice.set("Task queued for the AYRA worker.".to_owned());
                    load_factory(overview, projects, error);
                }
                Err(message) => error.set(message),
            }
        });
    };
    let run_pipeline = move |_| {
        let project_id = selected_project.get();
        let body = serde_json::to_string(&FactoryPipelineRunRequest {
            project_id: (!project_id.trim().is_empty()).then_some(project_id),
            template_name: selected_template.get(),
        })
        .unwrap();
        let token = csrf.get();
        spawn_local(async move {
            match api::<FactoryPipelineRunResponse>(
                "POST",
                "/api/development/factory/pipelines",
                Some(&body),
                Some(&token),
            )
            .await
            {
                Ok((_, result)) => {
                    notice.set(format!(
                        "Pipeline queued: {} ({} tasks).",
                        result.template_name,
                        result.task_ids.len()
                    ));
                    load_factory(overview, projects, error);
                    load_factory_pipelines(pipelines, error);
                }
                Err(message) => error.set(message),
            }
        });
    };
    view! {
        <div class="page">
            <div class="page-heading"><div><span class="eyebrow">"TASK RUNNER"</span><h2>"Factory"</h2><p>"Live queue and task execution. Tasks use AYRA's Ollama-only runner."</p></div></div>
            <p class="dashboard-error" role="alert">{move || error.get()}</p>
            <p class="dev-notice" role="status">{move || notice.get()}</p>
            <button type="button" class="secondary-button" on:click=move |_|{
                load_factory(overview, projects, error);
                load_factory_pipelines(pipelines, error);
            }>"Refresh queue"</button>
            {move || overview.get().map(|value| view! {
                <div class="content-grid">
                    <article class="panel-card"><h3>"Queued"</h3><strong>{value.queued}</strong></article>
                    <article class="panel-card"><h3>"Running"</h3><strong>{value.running}</strong></article>
                    <article class="panel-card"><h3>"Completed"</h3><strong>{value.completed}</strong></article>
                    <article class="panel-card"><h3>"Failed"</h3><strong>{value.failed}</strong></article>
                </div>
                <article class="panel-card">
                    <h3>"Queue a task"</h3>
                    <form class="stack-form" on:submit=queue_task>
                        <label><span>"Project"</span>
                            <select prop:value=move || selected_project.get() on:change=move |event|selected_project.set(event_target_value(&event)) required>
                                <option value="">"Select project"</option>
                                {move || projects.get().into_iter().map(|project| view! {
                                    <option value={project.id.clone()}>{project.name}</option>
                                }).collect_view()}
                            </select>
                        </label>
                        <label><span>"Task title"</span><input prop:value=move || title.get() on:input=move |event|title.set(event_target_value(&event)) required/></label>
                        <button class="primary-button">"Queue task"</button>
                    </form>
                </article>
                <article class="panel-card">
                    <h3>"Run pipeline"</h3>
                    <div class="stack-form">
                        <label><span>"Project"</span>
                            <select prop:value=move || selected_project.get() on:change=move |event|selected_project.set(event_target_value(&event))>
                                <option value="">"Create a new Factory project"</option>
                                {move || projects.get().into_iter().map(|project| view! {
                                    <option value={project.id.clone()}>{project.name}</option>
                                }).collect_view()}
                            </select>
                        </label>
                        <label><span>"Template"</span>
                            <select prop:value=move || selected_template.get() on:change=move |event|selected_template.set(event_target_value(&event))>
                                {move || pipelines.get().map(|value| value.templates.into_iter().map(|template| view! {
                                    <option value={template.name.clone()}>{format!("{} — {}", template.name, template.description)}</option>
                                }).collect_view())}
                            </select>
                        </label>
                        <button type="button" class="primary-button" on:click=run_pipeline>"Run safe pipeline"</button>
                    </div>
                </article>
                <article class="panel-card">
                    <h3>"Pipeline runs"</h3>
                    {move || pipelines.get().map(|value| {
                        if value.runs.is_empty() {
                            view! { <p>"No pipeline runs yet."</p> }.into_any()
                        } else {
                            value.runs.into_iter().map(|run| view! {
                                <div class="record-row">
                                    <strong>{format!("{} · {}", run.template_name, run.project_name)}</strong>
                                    <span class="task-status-badge">{format!("{} queued · {} running · {} completed · {} failed", run.queued, run.running, run.completed, run.failed)}</span>
                                    <small>{format!("Batch {} · {} tasks · {}", run.batch_id, run.total_tasks, run.created_at)}</small>
                                </div>
                            }).collect_view().into_any()
                        }
                    })}
                </article>
                <article class="panel-card">
                    <h3>"Recent runs"</h3>
                    {value.recent_tasks.into_iter().map(|task| {
                        let status_class = task_status_class(&task.status).to_owned();
                        view! {
                            <div class="record-row">
                                <strong>{task.title}</strong>
                                <span class={format!("task-status-badge {status_class}")}>{task.status}</span>
                                <small>{format!("{} · retries {}", task.project_name, task.retries)}</small>
                                {task.note.map(|note| view! { <small>{note}</small> })}
                            </div>
                        }
                    }).collect_view()}
                </article>
            })}
        </div>
    }
}

#[component]
fn BrowserAiPage() -> impl IntoView {
    let status = RwSignal::new(None::<BrowserRuntimeStatus>);
    let allowlist = RwSignal::new(None::<BrowserAllowlistResponse>);
    let error = RwSignal::new(String::new());
    let refresh = move || {
        spawn_local(async move {
            match api::<BrowserRuntimeStatus>("GET", "/api/development/browser/status", None, None).await {
                Ok((_, value)) => status.set(Some(value)),
                Err(message) => error.set(message),
            }
            match api::<BrowserAllowlistResponse>(
                "GET",
                "/api/development/browser/allowlist",
                None,
                None,
            )
            .await
            {
                Ok((_, value)) => allowlist.set(Some(value)),
                Err(message) => error.set(message),
            }
        });
    };
    refresh();
    view! {
        <div class="page">
            <div class="page-heading"><div><span class="eyebrow">"READ-ONLY STATUS"</span><h2>"Browser AI"</h2><p>"Browser operations stay disabled until a browser runtime is configured."</p></div></div>
            <p class="dashboard-error" role="alert">{move || error.get()}</p>
            {move || status.get().map(|value| view! {
                <article class="panel-card">
                    <div class="record-row"><strong>"Runtime"</strong><span>{value.runtime}</span></div>
                    <div class="record-row"><strong>"Chromium installed"</strong><span>{if value.runtime_installed {"Yes"} else {"No"}}</span></div>
                    <div class="record-row"><strong>"Runtime configured"</strong><span>{if value.configured {"Yes"} else {"No"}}</span></div>
                    <div class="record-row"><strong>"Active sessions"</strong><span>{value.active_sessions.map(|count| count.to_string()).unwrap_or_else(|| "Unknown".to_owned())}</span></div>
                    <p>{value.note}</p>
                </article>
            })}
            {move || allowlist.get().map(|value| view! {
                <article class="panel-card">
                    <h3>"Read-only domain allowlist"</h3>
                    {if value.domains.is_empty() {view! { <p>"No valid exact-match domains configured."</p> }.into_any()} else {value.domains.into_iter().map(|domain| view! { <div class="record-row"><code>{domain}</code></div> }).collect_view().into_any()}}
                    <p>{value.note}</p>
                </article>
            })}
            <button type="button" class="secondary-button" on:click=move |_|refresh()>"Refresh status"</button>
        </div>
    }
}

#[component]
fn SecurityPage() -> impl IntoView {
    let status = RwSignal::new(None::<SecurityStatusResponse>);
    let audit = RwSignal::new(None::<SecurityAuditPage>);
    let failed_logins = RwSignal::new(None::<FailedLoginPage>);
    let error = RwSignal::new(String::new());
    let refresh = move || {
        spawn_local(async move {
            match api::<SecurityStatusResponse>("GET", "/api/development/security/status", None, None).await {
                Ok((_, value)) => status.set(Some(value)),
                Err(message) => error.set(message),
            }
            match api::<SecurityAuditPage>("GET", "/api/development/security/audit-summary?limit=10", None, None).await {
                Ok((_, value)) => audit.set(Some(value)),
                Err(message) => error.set(message),
            }
            match api::<FailedLoginPage>("GET", "/api/development/security/failed-logins?limit=10", None, None).await {
                Ok((_, value)) => failed_logins.set(Some(value)),
                Err(message) => error.set(message),
            }
        });
    };
    refresh();
    view! {
        <div class="page">
            <div class="page-heading"><div><span class="eyebrow">"LIVE, READ-ONLY CHECKS"</span><h2>"Cybersecurity"</h2><p>"Configuration and audit signals only; configured integrations are not represented as active protection."</p></div></div>
            <p class="dashboard-error" role="alert">{move || error.get()}</p>
            {move || status.get().map(|value| view! {
                <div class="content-grid">
                    <article class="panel-card">
                        <h3>"Service health"</h3>
                        <div class="record-row"><strong>"Backend"</strong><span>{value.backend_health}</span></div>
                        <div class="record-row"><strong>"Database integrity"</strong><span>{value.database_health}</span></div>
                        <div class="record-row"><strong>"HTTPS domain"</strong><span>{value.https.domain}</span></div>
                        <div class="record-row"><strong>"Certificate"</strong><span>{format!("{} · {}", value.https.status, value.https.days_remaining.map(|days| format!("{days} days remaining")).unwrap_or_else(|| "expiry unknown".to_owned()))}</span></div>
                        <small>{value.https.note}</small>
                    </article>
                    <article class="panel-card">
                        <h3>"Security configuration"</h3>
                        <div class="record-row"><strong>"Key Vault"</strong><span>{if value.vault_configured {"Configured"} else {"Disabled"}}</span></div>
                        <div class="record-row"><strong>"Failed logins (24h)"</strong><span>{value.failed_logins_24h}</span></div>
                        <div class="record-row"><strong>"WAF"</strong><span>{value.waf_status}</span></div>
                        <div class="record-row"><strong>"IDS"</strong><span>{value.ids_status}</span></div>
                        <div class="record-row"><strong>"Semgrep"</strong><span>{value.semgrep_status}</span></div>
                        <div class="record-row"><strong>"Trivy"</strong><span>{value.trivy_status}</span></div>
                    </article>
                </div>
            })}
            <article class="panel-card">
                <h3>"Critical audit activity"</h3>
                {move || audit.get().map(|page| if page.events.is_empty() { view! { <p>"No critical audit events in the current page."</p> }.into_any() } else { page.events.into_iter().map(|event| view! {
                    <div class="record-row"><strong>{event.action}</strong><span>{event.result}</span><small>{format!("{} · {}", event.actor_email.unwrap_or_else(|| "system".to_owned()), event.created_at)}</small></div>
                }).collect_view().into_any() })}
            </article>
            <article class="panel-card">
                <h3>"Failed login attempts (24h)"</h3>
                {move || failed_logins.get().map(|page| if page.events.is_empty() { view! { <p>"No failed logins recorded in the current page."</p> }.into_any() } else { page.events.into_iter().map(|event| view! {
                    <div class="record-row"><strong>{event.actor_email.unwrap_or_else(|| "Unknown account".to_owned())}</strong><span>{event.result}</span><small>{event.created_at}</small></div>
                }).collect_view().into_any() })}
            </article>
            <button type="button" class="secondary-button" on:click=move |_| refresh()>"Refresh checks"</button>
        </div>
    }
}

#[component]
fn InfluencersPage(csrf: RwSignal<String>) -> impl IntoView {
    let influencers = RwSignal::new(Vec::<InfluencerEntry>::new());
    let leads = RwSignal::new(Vec::<InfluencerLeadEntry>::new());
    let name = RwSignal::new(String::new());
    let platform = RwSignal::new(String::new());
    let handle = RwSignal::new(String::new());
    let selected_influencer = RwSignal::new(String::new());
    let source_note = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());
    let notice = RwSignal::new(String::new());
    let refresh = move || {
        spawn_local(async move {
            match api::<Vec<InfluencerEntry>>("GET", "/api/development/influencers", None, None).await {
                Ok((_, value)) => influencers.set(value),
                Err(message) => error.set(message),
            }
            match api::<Vec<InfluencerLeadEntry>>("GET", "/api/development/influencers/leads", None, None).await {
                Ok((_, value)) => leads.set(value),
                Err(message) => error.set(message),
            }
        });
    };
    refresh();
    let create_influencer = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let body = serde_json::to_string(&CreateInfluencerRequest {
            name: name.get(),
            platform: platform.get(),
            handle: handle.get(),
        }).unwrap();
        let token = csrf.get();
        spawn_local(async move {
            match api::<InfluencerEntry>("POST", "/api/development/influencers", Some(&body), Some(&token)).await {
                Ok((_, created)) => {
                    selected_influencer.set(created.id.clone());
                    name.set(String::new());
                    platform.set(String::new());
                    handle.set(String::new());
                    notice.set("Influencer record saved.".to_owned());
                    refresh();
                }
                Err(message) => error.set(message),
            }
        });
    };
    let create_lead = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let body = serde_json::to_string(&CreateInfluencerLeadRequest {
            influencer_id: selected_influencer.get(),
            source_note: source_note.get(),
        }).unwrap();
        let token = csrf.get();
        spawn_local(async move {
            match api::<InfluencerLeadEntry>("POST", "/api/development/influencers/leads", Some(&body), Some(&token)).await {
                Ok(_) => {
                    source_note.set(String::new());
                    notice.set("Lead note saved.".to_owned());
                    refresh();
                }
                Err(message) => error.set(message),
            }
        });
    };
    view! {
        <div class="page">
            <div class="page-heading"><div><span class="eyebrow">"TENANT-SCOPED RECORDS"</span><h2>"Influencer Management"</h2><p>"Manual influencer records and lead notes. No scraping, outreach, or third-party access is performed."</p></div></div>
            <p class="dashboard-error" role="alert">{move || error.get()}</p>
            <p class="dev-notice" role="status">{move || notice.get()}</p>
            <div class="content-grid">
                <article class="panel-card">
                    <h3>"Add influencer"</h3>
                    <form class="stack-form" on:submit=create_influencer>
                        <label><span>"Name"</span><input prop:value=move || name.get() on:input=move |event| name.set(event_target_value(&event)) required maxlength="120"/></label>
                        <label><span>"Platform"</span><input prop:value=move || platform.get() on:input=move |event| platform.set(event_target_value(&event)) required maxlength="32" placeholder="Instagram, YouTube, etc."/></label>
                        <label><span>"Handle"</span><input prop:value=move || handle.get() on:input=move |event| handle.set(event_target_value(&event)) required maxlength="120"/></label>
                        <button class="primary-button">"Save influencer"</button>
                    </form>
                </article>
                <article class="panel-card">
                    <h3>"Record a lead note"</h3>
                    <form class="stack-form" on:submit=create_lead>
                        <label><span>"Influencer"</span><select prop:value=move || selected_influencer.get() on:change=move |event| selected_influencer.set(event_target_value(&event)) required>
                            <option value="">"Select influencer"</option>
                            {move || influencers.get().into_iter().map(|item| view! { <option value={item.id.clone()}>{format!("{} · {}", item.name, item.handle)}</option> }).collect_view()}
                        </select></label>
                        <label><span>"Note"</span><textarea prop:value=move || source_note.get() on:input=move |event| source_note.set(event_target_value(&event)) required maxlength="5000"></textarea></label>
                        <button class="primary-button">"Save note"</button>
                    </form>
                </article>
            </div>
            <article class="panel-card">
                <h3>"Influencers"</h3>
                {move || influencers.get().into_iter().map(|item| {
                    let id = item.id.clone();
                    let csrf = csrf;
                    let refresh = refresh;
                    view! {
                        <div class="record-row">
                            <strong>{item.name}</strong><span>{item.platform}</span><small>{item.handle}</small>
                            <button type="button" class="influencer-remove-button" on:click=move |_| {
                                let token = csrf.get();
                                let url = format!("/api/development/influencers/{id}");
                                spawn_local(async move {
                                    match api_empty("DELETE", &url, &token).await {
                                        Ok(_) => { notice.set("Influencer removed.".to_owned()); refresh(); }
                                        Err(message) => error.set(message),
                                    }
                                });
                            }>"Remove"</button>
                        </div>
                    }
                }).collect_view()}
            </article>
            <article class="panel-card">
                <h3>"Recent lead notes"</h3>
                {move || leads.get().into_iter().map(|lead| view! {
                    <div class="record-row"><strong>{lead.status}</strong><span>{lead.created_at}</span><small>{lead.source_note}</small></div>
                }).collect_view()}
            </article>
            <button type="button" class="secondary-button" on:click=move |_| refresh()>"Refresh records"</button>
        </div>
    }
}

#[component]
fn GitPage() -> impl IntoView {
    let status = RwSignal::new(None::<GitReadStatus>);
    let diff = RwSignal::new(None::<GitDiffResponse>);
    let error = RwSignal::new(String::new());
    let refresh = move || {
        spawn_local(async move {
            match api::<GitReadStatus>("GET", "/api/development/git/status", None, None).await {
                Ok((_, value)) => status.set(Some(value)),
                Err(message) => error.set(message),
            }
        });
    };
    refresh();
    view! {
        <div class="page">
            <div class="page-heading"><div><span class="eyebrow">"READ-ONLY STATUS"</span><h2>"Git"</h2><p>"Repository state and recent commits; write operations are disabled."</p></div></div>
            <p class="dashboard-error" role="alert">{move || error.get()}</p>
            {move || status.get().map(|value| view! {
                <article class="panel-card">
                    <div class="record-row"><strong>"Repository"</strong><span>{if value.available {"Available"} else {"Unavailable"}}</span></div>
                    <div class="record-row"><strong>"Branch"</strong><span>{value.branch.unwrap_or_else(|| "unknown".to_owned())}</span></div>
                    <div class="record-row"><strong>"HEAD"</strong><span>{value.head.unwrap_or_else(|| "unknown".to_owned())}</span></div>
                    <div class="record-row"><strong>"Modified / untracked"</strong><span>{format!("{} / {}", value.modified_count, value.untracked_count)}</span></div>
                    <p>{value.note}</p>
                    <h3>"Changed files"</h3>
                    {if value.changed_files.is_empty() {
                        view! { <p>"No modified or untracked paths."</p> }.into_any()
                    } else {
                        value.changed_files.into_iter().map(|line| {
                            let path = line.get(3..).unwrap_or(&line).trim().to_owned();
                            let requested_path = path.clone();
                            view! {
                                <button type="button" class="record-row" on:click=move |_| {
                                    let encoded = js_sys::encode_uri_component(&requested_path).as_string().unwrap_or_default();
                                    let url = format!("/api/development/git/diff?file={encoded}");
                                    spawn_local(async move {
                                        match api::<GitDiffResponse>("GET", &url, None, None).await {
                                            Ok((_, value)) => diff.set(Some(value)),
                                            Err(message) => error.set(message),
                                        }
                                    });
                                }><code>{line}</code></button>
                            }
                        }).collect_view().into_any()
                    }}
                    {move || diff.get().map(|value| view! {
                        <article class="panel-card">
                            <h3>{format!("Diff: {}", value.path)}</h3>
                            <pre>{if value.diff.is_empty() {"No tracked changes for this path.".to_owned()} else {value.diff}}</pre>
                            <p>{value.note}</p>
                        </article>
                    })}
                    <h3>"Recent commits"</h3>
                    {value.recent_commits.into_iter().map(|commit| view! { <div class="record-row"><code>{commit}</code></div> }).collect_view()}
                </article>
            })}
            <button type="button" class="secondary-button" on:click=move |_|refresh()>"Refresh status"</button>
        </div>
    }
}

#[component]
fn DeployPage() -> impl IntoView {
    let status = RwSignal::new(None::<DeployReadStatus>);
    let logs = RwSignal::new(None::<DeployLogsResponse>);
    let backups = RwSignal::new(None::<RollbackInfoResponse>);
    let error = RwSignal::new(String::new());
    let refresh = move || {
        spawn_local(async move {
            match api::<DeployReadStatus>("GET", "/api/development/deploy/status", None, None).await {
                Ok((_, value)) => status.set(Some(value)),
                Err(message) => error.set(message),
            }
            match api::<DeployLogsResponse>("GET", "/api/development/deploy/log?lines=50", None, None).await {
                Ok((_, value)) => logs.set(Some(value)),
                Err(message) => error.set(message),
            }
            match api::<RollbackInfoResponse>("GET", "/api/development/deploy/rollback-info", None, None).await {
                Ok((_, value)) => backups.set(Some(value)),
                Err(message) => error.set(message),
            }
        });
    };
    refresh();
    view! {
        <div class="page">
            <div class="page-heading"><div><span class="eyebrow">"READ-ONLY MONITOR"</span><h2>"Deploy & Monitor"</h2><p>"Live systemd service state and recent logs; deploy actions are disabled."</p></div></div>
            <p class="dashboard-error" role="alert">{move || error.get()}</p>
            {move || status.get().map(|value| view! {
                <article class="panel-card">
                    <div class="record-row"><strong>"Service"</strong><span>"ayraai-backend"</span></div>
                    <div class="record-row"><strong>"State"</strong><span>{format!("{} / {}", value.service_state, value.sub_state)}</span></div>
                    <div class="record-row"><strong>"Started"</strong><span>{value.started_at}</span></div>
                    <div class="record-row"><strong>"Uptime"</strong><span>{value.uptime_seconds.map(|seconds| format!("{seconds} seconds")).unwrap_or_else(|| "Unknown".to_owned())}</span></div>
                    <div class="record-row"><strong>"Last deploy marker"</strong><span>{value.last_deploy_at.unwrap_or_else(|| "Unknown (marker not found)".to_owned())}</span></div>
                    <p>{value.note}</p>
                </article>
            })}
            {move || logs.get().map(|value| view! {
                <article class="panel-card">
                    <h3>"Recent logs"</h3>
                    <p>{value.note}</p>
                    {value.lines.into_iter().map(|line| view! { <div class="record-row"><code>{line}</code></div> }).collect_view()}
                </article>
            })}
            {move || backups.get().map(|value| view! {
                <article class="panel-card">
                    <h3>"Available rollback backups"</h3>
                    <p>{value.note}</p>
                    {if value.backups.is_empty() {view! { <p>"No phase backups found in the configured backup directories."</p> }.into_any()} else {value.backups.into_iter().map(|path| view! { <div class="record-row"><code>{path}</code></div> }).collect_view().into_any()}}
                </article>
            })}
            <button type="button" class="secondary-button" on:click=move |_|refresh()>"Refresh status"</button>
        </div>
    }
}

#[component]
fn Shell(csrf:RwSignal<String>, actor:AuthUser)->impl IntoView{
    let path=route();
    let role=actor.role.clone();
    let active_panel_tool=RwSignal::new(String::new());
    let language=RwSignal::new(web_sys::window().and_then(|w|w.local_storage().ok().flatten()).and_then(|s|s.get_item("ayra_language").ok().flatten()).unwrap_or_else(||"auto".to_owned()));
    let panel_status=RwSignal::new("Idle".to_owned());
    if matches!(role.as_str(), "reseller" | "franchise" | "franchise_manager" | "client") && path != "/influencers" {
        return view! { <TenantPortal csrf actor/> }.into_any();
    }
    let allowed=role=="super_admin" || (role=="boss" && path=="/boss") || (matches!(role.as_str(), "reseller" | "franchise") && path=="/influencers");
    if !allowed { return view!{<main class="auth-page"><section class="auth-card"><span class="eyebrow">"403 FORBIDDEN"</span><h1>"Access denied"</h1><p>"Your role does not have access to this route."</p></section></main>}.into_any(); }
    if path=="/development" { return view!{<DevelopmentPage csrf/>}.into_any(); }
    if path=="/ayra-agent" { return view!{<AyraAgentPage csrf/>}.into_any(); }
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
                    "/super-admin/devices"=>view!{<DevicesPage csrf/>}.into_any(),
                    "/factory"=>view!{<FactoryPage csrf/>}.into_any(),
                    "/browser-ai"=>view!{<BrowserAiPage/>}.into_any(),
                    "/git"=>view!{<GitPage/>}.into_any(),
                    "/deploy"=>view!{<DeployPage/>}.into_any(),
                    "/cybersecurity"=>view!{<SecurityPage/>}.into_any(),
                    "/influencers"=>view!{<InfluencersPage csrf/>}.into_any(),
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
            Ok((_, response)) if response.authenticated => {
                if let Some(user) = response.user.clone() {
                    if user.role == "franchise" || user.role == "franchise_manager" {
                        if let Some(window) = web_sys::window() {
                            if let Ok(path) = window.location().pathname() {
                                let allowed = if user.role == "franchise_manager" {
                                    path == "/franchise" || path == "/franchise/"
                                } else {
                                    path == "/franchise" || path == "/franchise/" || path == "/influencers"
                                };
                                if !allowed {
                                    let _ = window.location().set_href("/franchise");
                                }
                            }
                        }
                    }
                }
                actor.set(response.user);
                screen.set(Screen::App);
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn provider_status(configured: bool, status: &str) -> ProviderRuntimeStatus {
        ProviderRuntimeStatus { configured, status: status.to_owned(), model: None }
    }

    fn status(default_active_provider: LlmProvider, ollama: ProviderRuntimeStatus, gemini: ProviderRuntimeStatus) -> AyraDevelopmentStatus {
        AyraDevelopmentStatus {
            default_active_provider,
            providers: LlmProviderStatuses {
                ollama,
                gemini,
                openai: provider_status(false, "unavailable"),
                deepseek: provider_status(false, "unavailable"),
                groq: provider_status(false, "unavailable"),
                huggingface: provider_status(false, "unavailable"),
                openrouter: provider_status(false, "unavailable"),
                nvidia: provider_status(false, "unavailable"),
                custom_openai_compatible: provider_status(false, "unavailable"),
            },
            avatar: AvatarServiceStatuses {
                did: AvatarServiceStatus { configured: false, status: "unavailable".to_owned() },
                elevenlabs: AvatarServiceStatus { configured: false, status: "unavailable".to_owned() },
                murf: AvatarServiceStatus { configured: false, status: "unavailable".to_owned() },
                ideogram: AvatarServiceStatus { configured: false, status: "unavailable".to_owned() },
            },
            image_configured: false,
            look_generation_available: false,
            default_image_url: None,
        }
    }

    #[test]
    fn uses_the_server_selected_provider_and_reports_unconfigured_providers() {
        let value = status(LlmProvider::Ollama, provider_status(true, "connected"), provider_status(false, "unavailable"));
        assert_eq!(value.default_active_provider, LlmProvider::Ollama);
        assert_eq!(provider_runtime(&value, LlmProvider::Gemini).status, "unavailable");
    }

    #[test]
    fn provider_value_round_trips_new_provider_names() {
        for provider in [LlmProvider::HuggingFace, LlmProvider::OpenRouter, LlmProvider::Nvidia] {
            assert_eq!(provider_from_value(provider_value(&provider)), provider);
        }
    }

    #[test]
    fn accent_auto_detection_is_not_overridden_by_the_ui() {
        assert_eq!(accent_override("auto"), None);
        assert_eq!(accent_override("natural_hindi"), Some(AccentStyle::NaturalHindi));
    }

    #[test]
    fn local_tts_language_follows_reply_text_when_input_and_reply_differ() {
        assert_eq!(local_tts_language("नमस्ते, थोड़ा आराम कीजिए।", "en"), "hi");
        assert_eq!(local_tts_language("Hello, take a short break.", "hi"), "hi");
        assert_eq!(local_tts_language("Hello, take a short break.", "en"), "en");
    }

}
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
fn trigger_franchise_download(filename: &str, mime: &str, content_base64: &str) -> Result<(), String> {
    let bytes = BASE64
        .decode(content_base64)
        .map_err(|_| "file content returned by the server is invalid".to_owned())?;
    let bytes = js_sys::Uint8Array::from(bytes.as_slice());
    let parts = js_sys::Array::new();
    parts.push(bytes.as_ref());
    let options = BlobPropertyBag::new();
    options.set_type(mime);
    let blob = Blob::new_with_u8_array_sequence_and_options(parts.as_ref(), &options)
        .map_err(|_| "could not prepare downloaded file".to_owned())?;
    let url = Url::create_object_url_with_blob(&blob)
        .map_err(|_| "could not create download URL".to_owned())?;
    let window = web_sys::window().ok_or_else(|| "browser unavailable".to_owned())?;
    let document = window
        .document()
        .ok_or_else(|| "document unavailable".to_owned())?;
    let anchor = document
        .create_element("a")
        .map_err(|_| "download link unavailable".to_owned())?
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .map_err(|_| "download link unavailable".to_owned())?;
    anchor.set_href(&url);
    anchor.set_download(filename);
    let cleanup = Closure::once_into_js(move || {
        let _ = Url::revoke_object_url(&url);
    });
    let cleanup = cleanup
        .dyn_ref::<js_sys::Function>()
        .ok_or_else(|| "download cleanup could not be scheduled".to_owned())?;
    window
        .set_timeout_with_callback_and_timeout_and_arguments_0(cleanup, 30_000)
        .map_err(|_| "download cleanup could not be scheduled".to_owned())?;
    anchor.click();
    Ok(())
}

        if !js_sys::Reflect::get(&result,&"isFinal".into()).ok().and_then(|value|value.as_bool()).unwrap_or(true) { return None; }
        let alternative=js_sys::Reflect::get(&result,&0.into()).ok()?;
        js_sys::Reflect::get(&alternative,&"transcript".into()).ok()?.as_string().map(|text|text.trim().to_owned()).filter(|text|!text.is_empty())
    }).collect::<Vec<_>>().join(" ")
}

fn speech_recognition_available() -> bool {
    let window = web_sys::window().unwrap();
    js_sys::Reflect::has(&window, &"SpeechRecognition".into()).unwrap_or(false) || js_sys::Reflect::has(&window, &"webkitSpeechRecognition".into()).unwrap_or(false)
}
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
struct RhubarbMouthCue {
    start: f64,
    end: f64,
    value: String,
}

#[derive(Debug, serde::Deserialize)]
struct KokoroLipsyncResponse {
    audio_base64: String,
    mouth_cues: Vec<RhubarbMouthCue>,
    engine: String,
}

fn valid_rhubarb_shape(shape: &str) -> bool {
    matches!(shape, "A" | "B" | "C" | "D" | "E" | "F" | "X")
}

async fn speak_kokoro_reply(
    text: &str,
    context_text: &str,
    language: &str,
    csrf: &str,
    state: RwSignal<String>,
    speaking_state: &'static str,
    idle_state: &'static str,
    mouth_pulse: RwSignal<bool>,
) -> Result<(), String> {
    let window = web_sys::window().ok_or_else(|| "browser unavailable".to_owned())?;
    let headers = Headers::new().map_err(|_| "voice request headers unavailable".to_owned())?;
    headers.set("accept", "application/json").map_err(|_| "voice request headers unavailable".to_owned())?;
    headers.set("content-type", "application/json").map_err(|_| "voice request headers unavailable".to_owned())?;
    headers.set("x-csrf-token", csrf).map_err(|_| "voice request headers unavailable".to_owned())?;

    let request_init = RequestInit::new();
    request_init.set_method("POST");
    request_init.set_mode(RequestMode::SameOrigin);
    request_init.set_credentials(RequestCredentials::Include);
    request_init.set_headers(&headers);
    request_init.set_body(&wasm_bindgen::JsValue::from_str(
        &json!({"text": text, "lang": language}).to_string(),
    ));
    let request = Request::new_with_str_and_init("/api/development/voice/tts/lipsync", &request_init)
        .map_err(|_| "local voice request could not be created".to_owned())?;
    let response: Response = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|_| "local voice request failed".to_owned())?
        .dyn_into()
        .map_err(|_| "local voice response was invalid".to_owned())?;
    if !response.ok() {
        let detail = JsFuture::from(response.text().map_err(|_| "local voice error was unavailable".to_owned())?)
            .await
            .ok()
            .and_then(|value| value.as_string())
            .and_then(|value| serde_json::from_str::<ApiError>(&value).ok())
            .map(|error| error.error)
            .unwrap_or_else(|| format!("HTTP {}", response.status()));
        return Err(detail);
    }

    let response_data = JsFuture::from(
        response.json().map_err(|_| "local lip-sync response was unavailable".to_owned())?,
    )
    .await
    .map_err(|_| "local lip-sync response could not be read".to_owned())?;
    let response_json = js_sys::JSON::stringify(&response_data)
        .map_err(|_| "local lip-sync response was invalid".to_owned())?
        .as_string()
        .ok_or_else(|| "local lip-sync response was invalid".to_owned())?;
    let lipsync: KokoroLipsyncResponse = serde_json::from_str(&response_json)
        .map_err(|_| "local lip-sync response was invalid".to_owned())?;
    if lipsync.engine != "local_any-tts_kokoro-82m+rhubarb-lip-sync-1.14.0"
        || lipsync.mouth_cues.is_empty()
        || lipsync.mouth_cues.iter().any(|cue| {
            !cue.start.is_finite()
                || !cue.end.is_finite()
                || cue.start < 0.0
                || cue.end <= cue.start
                || !valid_rhubarb_shape(&cue.value)
        })
    {
        return Err("local lip-sync response failed validation".to_owned());
    }
    let audio_bytes = BASE64
        .decode(&lipsync.audio_base64)
        .map_err(|_| "local voice audio had an invalid encoding".to_owned())?;
    if audio_bytes.is_empty() {
        return Err("local voice audio was empty".to_owned());
    }
    let audio_data = js_sys::Uint8Array::from(audio_bytes.as_slice());
    let cue_json = serde_json::to_string(&lipsync.mouth_cues)
        .map_err(|_| "local lip-sync cues could not be prepared".to_owned())?;
    let cues = js_sys::JSON::parse(&cue_json)
        .map_err(|_| "local lip-sync cues could not be read".to_owned())?;
    let manager = js_sys::Reflect::get(window.as_ref(), &"ayraPortraitAvatar".into())
        .map_err(|_| "AYRA portrait controller is unavailable".to_owned())?;
    let speak = js_sys::Reflect::get(&manager, &"speak".into())
        .ok()
        .and_then(|value| value.dyn_into::<js_sys::Function>().ok())
        .ok_or_else(|| "AYRA portrait speech player is unavailable".to_owned())?;
    let playback = speak
        .call3(
            &manager,
            audio_data.as_ref(),
            &cues,
            &wasm_bindgen::JsValue::from_str(context_text),
        )
        .map_err(|_| "AYRA portrait speech could not start".to_owned())?
        .dyn_into::<js_sys::Promise>()
        .map_err(|_| "AYRA portrait speech player returned an invalid result".to_owned())?;
    state.set(speaking_state.to_owned());
    mouth_pulse.set(true);
    JsFuture::from(playback)
        .await
        .map_err(|_| "AYRA portrait speech playback failed".to_owned())?;
    mouth_pulse.set(false);
    state.set(idle_state.to_owned());
    Ok(())
}

fn speak_with_kokoro(
    text: String,
    context_text: String,
    tts_language: &'static str,
    csrf: String,
    state: RwSignal<String>,
    speaking_state: &'static str,
    idle_state: &'static str,
    mouth_pulse: RwSignal<bool>,
    notice: RwSignal<String>,
) {
    spawn_local(async move {
        if let Err(error) = speak_kokoro_reply(
            &text,
            &context_text,
            tts_language,
            &csrf,
            state,
            speaking_state,
            idle_state,
            mouth_pulse,
        ).await {
            notice.set(format!("Local Kokoro/Rhubarb voice failed: {error}"));
            mouth_pulse.set(false);
            state.set(idle_state.to_owned());
        }
    });
}

fn local_tts_language(text: &str, reply_lang: &str) -> &'static str {
    let contains_devanagari = text.chars().any(|character| ('\u{0900}'..='\u{097f}').contains(&character));
    if contains_devanagari || reply_lang.to_ascii_lowercase().starts_with("hi") {
        "hi"
    } else {
        "en"
    }
}

fn task_status_class(status: &str) -> &'static str {
    match status {
        "queued" => "queued",
        "running" => "running",
        "completed" => "completed",
        "failed" => "failed",
        _ => "unknown",
    }
}

#[component]
fn DevelopmentPage(csrf:RwSignal<String>) -> impl IntoView {
    let browser_open=RwSignal::new(false); let explorer_open=RwSignal::new(false); let project_create_open=RwSignal::new(false); let pending_approvals=RwSignal::new(None::<i64>); let browser_runtime=RwSignal::new(None::<BrowserRuntimeStatus>);
    let projects=RwSignal::new(Vec::<DevelopmentProjectEntry>::new()); let selected_project=RwSignal::new(String::new()); let new_project_name=RwSignal::new(String::new());
    let files=RwSignal::new(Vec::<DevelopmentFileEntry>::new()); let tasks=RwSignal::new(Vec::<DevelopmentTaskEntry>::new()); let preview=RwSignal::new(None::<DevelopmentFileContentResponse>);
    let events=RwSignal::new(Vec::<SystemEvent>::new());  let active_tool=RwSignal::new(String::new()); let key_count=RwSignal::new(0usize); let memory_offset=RwSignal::new(0i64); let batch_tasks_time=RwSignal::new(String::new()); let keys=RwSignal::new(Vec::<AyraKeyEntry>::new()); let key_label=RwSignal::new(String::new()); let key_type=RwSignal::new("other".to_owned()); let key_url=RwSignal::new(String::new()); let key_username=RwSignal::new(String::new()); let key_password=RwSignal::new(String::new()); let key_form_open=RwSignal::new(false); let memories=RwSignal::new(Vec::<AyraMemoryEntry>::new()); let memory_text=RwSignal::new(String::new()); let memory_category=RwSignal::new(String::new()); let batch_tasks_text=RwSignal::new(String::new()); let task_title=RwSignal::new(String::new()); let notice=RwSignal::new(String::new()); let ayra_action=RwSignal::new("Idle".to_owned()); let engine_label=RwSignal::new("Checking runtime...".to_owned()); let ayra_state=RwSignal::new("idle".to_owned()); let language=RwSignal::new(web_sys::window().and_then(|w|w.local_storage().ok().flatten()).and_then(|s|s.get_item("ayra_language").ok().flatten()).unwrap_or_else(||"auto".to_owned())); let voice_target=RwSignal::new("composer".to_owned()); let voice_muted=RwSignal::new(web_sys::window().and_then(|w|w.local_storage().ok().flatten()).and_then(|s|s.get_item("ayra_voice_muted").ok().flatten()).is_some_and(|v|v=="true")); let messages=RwSignal::new(Vec::<AyraMessageEntry>::new()); let streaming_reply=RwSignal::new(String::new());
    let history_status=RwSignal::new("loading".to_owned());
    let mouth_pulse=RwSignal::new(false);
    let push_event=move|kind:&'static str,text:String| events.update(|items|items.insert(0,SystemEvent{kind,text,timestamp:system_timestamp()}));
    spawn_local(async move{if let Ok((_,overview))=api::<OverviewResponse>("GET","/api/super-admin/overview",None,None).await{pending_approvals.set(Some(overview.pending_approvals));}});

    let load_project=std::sync::Arc::new(move||{let project_id=selected_project.get();files.set(Vec::new());tasks.set(Vec::new());preview.set(None);streaming_reply.set(String::new());load_ayra_history(project_id.clone(),selected_project,messages,history_status,notice);if project_id.is_empty(){return;}let f=project_id.clone();let t=project_id.clone();spawn_local(async move{let url=format!("/api/development/projects/{f}/files");if let Ok((_,v))=api::<Vec<DevelopmentFileEntry>>("GET",&url,None,None).await{files.set(v);}let url=format!("/api/development/projects/{t}/tasks");if let Ok((_,v))=api::<Vec<DevelopmentTaskEntry>>("GET",&url,None,None).await{tasks.set(v);}});});
    let load_project_for_projects=load_project.clone();
    let active_tool_for_task_poll=active_tool;
    let selected_project_for_task_poll=selected_project;
    let tasks_for_task_poll=tasks;
    let messages_for_task_poll=messages;
    let notice_for_task_poll=notice;
    if let Some(window)=web_sys::window(){
        let poll=Closure::wrap(Box::new(move||{
            if active_tool_for_task_poll.get()!="task"{return;}
            let project_id=selected_project_for_task_poll.get();
            if project_id.is_empty(){return;}
            let expected_project=project_id.clone();
            spawn_local(async move{
                let tasks_url=format!("/api/development/projects/{project_id}/tasks");
                match api::<Vec<DevelopmentTaskEntry>>("GET",&tasks_url,None,None).await{
                    Ok((_,value)) if selected_project_for_task_poll.get()==expected_project=>tasks_for_task_poll.set(value),
                    Ok(_)=>{},
                    Err(error) if selected_project_for_task_poll.get()==expected_project=>notice_for_task_poll.set(error),
                    Err(_)=>{},
                }
                let history_url=format!("/api/development/projects/{expected_project}/ayra/messages");
                match api::<Vec<AyraMessageEntry>>("GET",&history_url,None,None).await{
                    Ok((_,history)) if selected_project_for_task_poll.get()==expected_project=>messages_for_task_poll.set(history),
                    Ok(_)=>{},
                    Err(error) if selected_project_for_task_poll.get()==expected_project=>notice_for_task_poll.set(format!("Conversation history unavailable: {error}")),
                    Err(_)=>{},
                }
            });
        }) as Box<dyn FnMut()>);
        if let Ok(interval)=window.set_interval_with_callback_and_timeout_and_arguments_0(poll.as_ref().unchecked_ref(),5000){
            TASK_POLL_HANDLERS.with(|handlers|{handlers.borrow_mut().insert(interval,poll);});
            on_cleanup(move||{
                if let Some(window)=web_sys::window(){window.clear_interval_with_handle(interval);}
                TASK_POLL_HANDLERS.with(|handlers|{handlers.borrow_mut().remove(&interval);});
            });
        }
    }
    let load_projects=std::sync::Arc::new(move||{let load_project=load_project_for_projects.clone();spawn_local(async move{match api::<Vec<DevelopmentProjectEntry>>("GET","/api/development/projects",None,None).await{Ok((_,value))=>{let stored=web_sys::window().and_then(|w|w.local_storage().ok().flatten()).and_then(|s|s.get_item("ayra_selected_project").ok().flatten());let current=selected_project.get();let selected=if value.iter().any(|p|p.id==current){current}else if stored.as_ref().is_some_and(|id|value.iter().any(|p|p.id==*id)){stored.unwrap()}else{value.first().map(|p|p.id.clone()).unwrap_or_default()};selected_project.set(selected.clone());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){if selected.is_empty(){let _=storage.remove_item("ayra_selected_project");}else{let _=storage.set_item("ayra_selected_project",&selected);}}projects.set(value);load_project();},Err(message)=>notice.set(message)}});});
    load_projects();
    spawn_local(async move { if let Ok((_,value))=api::<Vec<AyraKeyEntry>>("GET","/api/development/keys",None,None).await { key_count.set(value.len()); } });
    spawn_local(async move { if let Ok((_,value))=api::<serde_json::Value>("GET","/api/development/voice/status",None,None).await { engine_label.set(format!("Translate: {} | STT: {} | TTS: {}",value.get("translate").and_then(|v|v.as_str()).unwrap_or("unknown"),value.get("stt").and_then(|v|v.as_str()).unwrap_or("unknown"),value.get("tts").and_then(|v|v.as_str()).unwrap_or("unknown"))); } });
    spawn_local(async move { match api::<BrowserRuntimeStatus>("GET","/api/development/browser/status",None,None).await { Ok((_,value))=>browser_runtime.set(Some(value)),Err(error)=>notice.set(format!("Browser status unavailable: {error}")) } });

    let create_project=std::sync::Arc::new(move||{let body=serde_json::to_string(&CreateDevelopmentProjectRequest{name:new_project_name.get()}).unwrap();let token=csrf.get();let load_projects=load_projects.clone();spawn_local(async move{match api::<DevelopmentProjectEntry>("POST","/api/development/projects",Some(&body),Some(&token)).await{    Ok((_,project))=>{selected_project.set(project.id.clone());messages.set(Vec::new());events.set(Vec::new());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_selected_project",&project.id);}new_project_name.set(String::new());project_create_open.set(false);notice.set(format!("Project created: {}",project.name));load_projects();},Err(message)=>notice.set(message)}});});

    let create_project_handler=create_project.clone();
    let create_project_callback=Callback::new(move |_: ()| create_project_handler());
    let load_project_for_upload=load_project.clone();
    let on_file_change=move|ev:leptos::ev::Event|{let input=event_target::<web_sys::HtmlInputElement>(&ev);let Some(file)=input.files().and_then(|files|files.get(0))else{return};input.set_value("");let project_id=selected_project.get();if project_id.is_empty(){notice.set("Select or create a project before uploading.".to_owned());return;}let token=csrf.get();let name=file.name();let size=file.size() as i64;let load_project=load_project_for_upload.clone();notice.set(format!("Uploading {} ({})...",name,format_bytes(size)));ayra_action.set(format!("Uploading {}",name));spawn_local(async move{match upload_file_api(&project_id,&file,&token).await{Ok(metadata)=>{let short=metadata.sha256.chars().take(12).collect::<String>();let message=format!("Uploaded {} (sha256 {})",metadata.filename,short);notice.set(message.clone());push_event("SYSTEM",message);ayra_action.set("Idle".to_owned());load_project();},Err(message)=>{notice.set(message.clone());push_event("SYSTEM",message);ayra_action.set("Idle".to_owned());}}});};
    let open_file_picker=move||{if selected_project.get().is_empty(){notice.set("Select or create a project before uploading.".to_owned());return;}notice.set("Choose a file to upload. The Uploads API is live.".to_owned());if let Some(input)=web_sys::window().and_then(|w|w.document()).and_then(|d|d.get_element_by_id("development-file-input")).and_then(|e|e.dyn_into::<web_sys::HtmlInputElement>().ok()){input.click();}else{notice.set("File picker unavailable.".to_owned());}};

    let read_file=move|file:DevelopmentFileEntry|{let project_id=selected_project.get();let file_id=file.id.clone();let limit=if file.size_bytes<=65_536{file.size_bytes.max(1) as usize}else{64};spawn_local(async move{let url=format!("/api/development/projects/{project_id}/files/{file_id}/content?offset=0&limit={limit}");match api::<DevelopmentFileContentResponse>("GET",&url,None,None).await{Ok((_,value))=>{let message=if value.encoding=="text"{format!("Read {} ({} bytes)",value.filename,value.bytes_read)}else{format!("Read {} ({} bytes, sha256 {}, first chunk {})",value.filename,value.size_bytes,value.sha256.chars().take(12).collect::<String>(),value.preview.chars().take(128).collect::<String>())};preview.set(Some(value));notice.set(message.clone());push_event("SYSTEM",message);},Err(message)=>notice.set(message)}});};

    let export_zip=move|_: leptos::ev::MouseEvent|{let project_id=selected_project.get();if project_id.is_empty(){notice.set("Select or create a project before exporting.".to_owned());return;}let included=files.get().iter().filter(|f|!is_sensitive_filename(&f.filename)).count();let excluded=files.get().len().saturating_sub(included);match trigger_zip_download(&project_id){Ok(_)=>{let message=format!("Zip download started: {included} files, {excluded} excluded");notice.set(message.clone());push_event("SYSTEM",message);},Err(message)=>notice.set(message)}};

    let queue_task=std::sync::Arc::new(move||{
        let project_id=selected_project.get(); let text=task_title.get().trim().to_owned();
        if project_id.is_empty(){notice.set("Select or create a project first.".to_owned());ayra_state.set("confused".to_owned());return;}
        if text.is_empty(){notice.set("Enter a message for AYRA.".to_owned());ayra_state.set("confused".to_owned());return;}
        if !voice_muted.get(){prime_audio_context(notice);}
        let body=serde_json::to_string(&AyraMessageRequest{text:text.clone(),input_mode:"text".to_owned(),language_hint:Some(language.get())}).unwrap();
        let token=csrf.get();
        let url=format!("/api/development/projects/{project_id}/ayra/messages/stream");
        let expected_project=project_id.clone();
        ayra_action.set("Thinking".to_owned()); ayra_state.set("thinking".to_owned());
        streaming_reply.set(String::new());
        spawn_local(async move{
            let reply_stream=streaming_reply;
            let selected=selected_project;
            let expected=expected_project.clone();
            let result=api_stream::<AyraMessageResponse,_>(&url,&body,&token,move|delta|{
                if selected.get()==expected{
                    reply_stream.update(|reply|reply.push_str(delta));
                    ayra_action.set("Replying live".to_owned());
                    ayra_state.set("working".to_owned());
                }
            }).await;
            match result{
                Ok((_,response))=>{
                    let task_queued=!response.task_id.is_empty();
                    if selected_project.get()==expected_project{
                        task_title.set(String::new());
                        let entry=AyraMessageEntry{
                            id:response.message_id.clone(),
                            project_id:expected_project.clone(),
                            input_mode:"text".to_owned(),
                            user_text:text.clone(),
                            detected_lang:response.detected_lang.clone(),
                            translated_text:response.translated_text.clone(),
                            reply_text:response.reply_text.clone(),
                            reply_lang:response.reply_lang.clone(),
                            state:response.state.clone(),
                            task_id:if task_queued{Some(response.task_id.clone())}else{None},
                            note:(!response.note.is_empty()).then(||response.note.clone()),
                            created_at:system_timestamp(),
                        };
                        messages.update(|history|{
                            history.insert(0,entry);
                            history.truncate(50);
                        });
                        history_status.set("loaded".to_owned());
                        streaming_reply.set(String::new());
                    }
                    if task_queued&&selected_project.get()==expected_project{
                        let task_project=expected_project.clone();
                        let current_project=selected_project;
                        let current_tasks=tasks;
                        spawn_local(async move{
                            let task_url=format!("/api/development/projects/{task_project}/tasks");
                            match api::<Vec<DevelopmentTaskEntry>>("GET",&task_url,None,None).await{
                                Ok((_,items)) if current_project.get()==task_project=>current_tasks.set(items),
                                Ok(_)=>{},
                                Err(error)=>notice.set(format!("Task list refresh failed: {error}")),
                            }
                        });
                    }
                    notice.set((if task_queued{"Task added to the queue."}else{"AYRA replied."}).to_owned());
                    ayra_action.set(if task_queued{"Task queued".to_owned()}else{"AYRA replied".to_owned()});
                    if voice_muted.get(){ayra_state.set("idle".to_owned());}
                    else{
                        speak_with_kokoro(
                            response.reply_text.clone(),
                            text.clone(),
                            local_tts_language(&response.reply_text,&response.reply_lang),
                            csrf.get(),
                            ayra_state,
                            "speaking",
                            "idle",
                            mouth_pulse,
                            notice,
                        );
                    }
                },
                Err(message)=>{notice.set(message.clone());push_event("SYSTEM",message);ayra_action.set("Idle".to_owned());ayra_state.set("confused".to_owned());}
            }
        });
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
        prime_audio_context(notice);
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
    let groups: [(&str, &[&str]); 9] = [
        ("Factory", &["Pipeline", "Templates", "Runs"]),
        ("Browser AI", &["Sessions", "Automation", "Browser health"]),
        ("Code & Files", &["Explorer", "Editor", "Uploads"]),
        ("Git", &["Status", "Branches", "History"]),
        ("Build & Tests", &["Build", "Tests"]),
        ("Deploy & Monitor", &["Deploy", "Logs", "Metrics"]),
        ("Memory/Skills", &["Memory", "Skills", "Context"]),
        ("Integrations & Leads", &["GitHub", "Cloudflare", "Keys", "Influencers"]),
        ("Settings", &["Workspace", "Cybersecurity", "Preferences"]),
    ];

    view! {
        <div class="development-workspace" on:keydown=move|event|{if event.key()=="Escape"{active_tool.set(String::new());}}>
            <button type="button" class="development-mobile-nav-toggle" aria-label="Open Development navigation" on:click=move |_| { if let Some(w)=web_sys::window(){ if let Some(d)=w.document(){ if let Some(app)=d.query_selector(".development-workspace").ok().flatten(){ let _=app.class_list().toggle("sidebar-open"); } } } }>"☰"</button>
            <aside class="development-sidebar" aria-label="Development navigation">
                <div class="development-brand"><span class="brand-mark">"DV"</span><div><strong>"SOFTWARE VALA"</strong><span>"Development"</span></div></div>
                <nav class="dev-groups">
                    {groups.into_iter().map(|(title, items)| {
                        view! {
                            <details class="dev-group">
                                <summary><span>{title}</span><span class="chevron">"⌄"</span></summary>
                                <div class="dev-group-items">
                                    {items.iter().map(|item| {
                                        let label = *item;
                                        let target = match (title, label) {
                                            ("Factory", _) => Some("/factory"),
                                            ("Browser AI", _) => Some("/browser-ai"),
                                            ("Git", _) => Some("/git"),
                                            ("Deploy & Monitor", _) => Some("/deploy"),
                                            (_, "Security") | (_, "Cybersecurity") => Some("/cybersecurity"),
                                            (_, "Influencers") => Some("/influencers"),
                                            _ => None,
                                        };
                                        let open_file_picker = open_file_picker_for_sidebar.clone();
                                        let click = move |_| {
                                            if label == "Uploads" {
                                                open_file_picker();
                                            } else if label == "Keys" {
                                                active_tool.set("key".to_owned());
                                                spawn_local(async move {
                                                    match api::<Vec<AyraKeyEntry>>("GET", "/api/development/keys", None, None).await {
                                                        Ok((_, items)) => keys.set(items),
                                                        Err(_) => notice.set("Key Vault is unavailable.".to_owned()),
                                                    }
                                                });
                                            } else if let Some(path) = target {
                                                if let Some(window) = web_sys::window() { let _ = window.location().set_href(path); }
                                            } else {
                                                show_notice("This section is not connected.");
                                            }
                                        };
                                        view! { <button type="button" on:click=click>{label}</button> }
                                    }).collect_view()}
                                </div>
                            </details>
                        }
                    }).collect_view()}
                </nav>
                <div class="dev-sidebar-footer"><a href="/">"← Control Center"</a><span><i class="status-dot success"></i>"Session active"</span></div>
            </aside>
            <main class="development-center" aria-label="Development workspace">
                <div class="status-strip" role="status">
                    <span class=move||if ayra_action.get()=="Thinking"||ayra_action.get()=="Replying live"{"status-dot active"}else{"status-dot success"}></span>
                    <span class:thinking=move||ayra_action.get()=="Thinking"||ayra_action.get()=="Replying live">{move||format!("AYRA · {}",ayra_action.get())}</span>
                    <button type="button" class="icon-button grid-button" title="Browser sessions" aria-label="Open browser sessions" on:click=move |_|browser_open.update(|v|*v=!*v)>"⌗"</button>
                    <Show when=move||browser_open.get() fallback=||()>
                        <div class="browser-popover" role="dialog" aria-label="Browser status">
                            <strong>"Browser status"</strong>
                            <p>{move||browser_runtime.get().map(|status|status.note).unwrap_or_else(||"Checking browser runtime.".to_owned())}</p>
                            <button type="button" on:click=move |_|browser_open.set(false)>"Close"</button>
                        </div>
                    </Show>
                </div>
                <div class="browser-empty" role="status"><span>{move||browser_runtime.get().map(|status|if status.runtime_installed{"No active browser session".to_owned()}else{"No active browser session · Browser runtime unavailable".to_owned()}).unwrap_or_else(||"Checking browser runtime".to_owned())}</span></div>
                <button type="button" class="secondary-button explorer-toggle" on:click=move |_|explorer_open.update(|v|*v=!*v)>"Open repository explorer"</button>
                <Show when=move||explorer_open.get() fallback=||()>
                    <section class="explorer-panel">
                        <span class="eyebrow">"PROJECT FILES"</span>
                        {move||if files.get().is_empty(){view!{<p>"No uploaded files yet."</p>}.into_any()}else{files.get().into_iter().map(|file|{let file_for_read=file.clone();view!{<button type="button" class="file-row" on:click=move |_|read_file(file_for_read.clone())><strong>{file.filename.clone()}</strong><span>{format_bytes(file.size_bytes)}</span><small>{file.sha256.chars().take(12).collect::<String>()}</small></button>}}).collect_view().into_any()}}
                        <Show when=move||preview.get().is_some() fallback=||()>
                            {move||preview.get().map(|value|view!{<div class="file-preview"><strong>{value.filename}</strong><small>{format!("{} bytes · {}",value.size_bytes,value.encoding)}</small><pre>{value.preview}</pre></div>})}
                        </Show>
                    </section>
                </Show>
                <p class="dev-notice" role="status">{move||notice.get()}</p>
            </main>
            <button type="button" class="mobile-ayra-toggle" aria-label="Open AYRA panel" on:click=move |_| { if let Some(w)=web_sys::window(){ if let Some(d)=w.document(){ if let Some(p)=d.query_selector(".shared-ayra-panel,.ayra-panel").ok().flatten(){ let _=p.class_list().toggle("ayra-open"); } } } }>"AYRA"</button>
            <aside class="ayra-panel" aria-label="AYRA panel" data-state=move||ayra_state.get().to_ascii_lowercase() on:keydown=move|ev|{if ev.key()=="Escape"{active_tool.set(String::new());}}><Show when=move||!active_tool.get().is_empty() fallback=||()><div class="drawer-scrim" role="presentation" on:click=move |_|active_tool.set(String::new())></div></Show>
                <section class="ayra-panel-top">
                    <AyraAvatarVideo class="ayra-development-video" state=ayra_state mouth_pulse/>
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
                <Show when=move||active_tool.get()=="task" fallback=||()>
                    <div class="ayra-inline-tool" role="dialog" aria-modal="true">
                        <div class="ayra-inline-tool-head"><strong>"DAY TASKS"</strong><button type="button" aria-label="Close" on:click=move |_|active_tool.set(String::new())>"×"</button></div>
                        <input aria-label="Scheduled time" type="time" prop:value=move||batch_tasks_time.get() on:input=move|ev|batch_tasks_time.set(event_target_value(&ev))/>
                        <textarea aria-label="Full day tasks" placeholder="One task per line..." on:focus=move |_|voice_target.set("batch_tasks".to_owned()) prop:value=move||batch_tasks_text.get() on:input=move|ev|batch_tasks_text.set(event_target_value(&ev))></textarea>
                        <button type="button" class="ayra-inline-action" on:click=move |_|{
                            let project=selected_project.get();
                            if project.is_empty(){notice.set("Select a project first".to_owned());return;}
                            let batch_items=batch_tasks_text.get().lines().map(str::trim).filter(|v|!v.is_empty()).map(|title|BatchDevelopmentTaskItem{title:title.to_owned(),description:None,scheduled_for:if batch_tasks_time.get().is_empty(){None}else{Some(batch_tasks_time.get())}}).collect::<Vec<_>>();
                            if batch_items.is_empty(){notice.set("Enter at least one task".to_owned());return;}
                            let body=serde_json::to_string(&BatchDevelopmentTaskRequest{tasks:batch_items}).unwrap();
                            let token=csrf.get();
                            spawn_local(async move{
                                let url=format!("/api/development/projects/{project}/tasks/batch");
                                match api::<Vec<DevelopmentTaskEntry>>("POST",&url,Some(&body),Some(&token)).await{
                                    Ok((_,value))=>{
                                        batch_tasks_text.set(String::new());
                                        notice.set(format!("{} tasks added to the queue.",value.len()));
                                        let task_url=format!("/api/development/projects/{project}/tasks");
                                        match api::<Vec<DevelopmentTaskEntry>>("GET",&task_url,None,None).await{
                                            Ok((_,items))=>tasks.set(items),
                                            Err(error)=>notice.set(error),
                                        }
                                    }
                                    Err(error)=>notice.set(error),
                                }
                            });
                        }>"Add All Tasks to AYRA"</button>
                        {move||if tasks.get().is_empty(){view!{<p>"No tasks for this project."</p>}.into_any()}else{tasks.get().into_iter().take(20).map(|task|{
                            let status_class=format!("task-status-badge {}",task_status_class(&task.status));
                            view!{
                                <div class="ayra-mini-task">
                                    <div class="ayra-mini-task-heading"><strong>{task.title}</strong><span class={status_class}>{task.status}</span></div>
                                    {task.note.map(|note|view!{<small class="ayra-mini-task-note">{note}</small>})}
                                    {task.completed_at.map(|completed_at|view!{<small class="ayra-mini-task-meta">{"Completed "}{completed_at}</small>})}
                                    {(task.retries>0).then(||view!{<small class="ayra-mini-task-meta">{format!("Retries: {}",task.retries)}</small>})}
                                </div>
                            }
                        }).collect_view().into_any()}}
                    </div>
                </Show>
                <Show when=move||active_tool.get()=="mic" fallback=||()><div class="ayra-inline-tool" role="dialog" aria-modal="true"><div class="ayra-inline-tool-head"><strong>"MIC / SPEAKER"</strong><button type="button" aria-label="Close" on:click=move |_|active_tool.set(String::new())>"×"</button></div><p>{move||if ayra_state.get()=="listening"{"Listening — speak now."}else if ayra_state.get()=="speaking"{"Speaking reply via local Kokoro."}else{"Idle — tap Mic to listen or AYRA reply will speak when available."}}</p><label class="ayra-inline-toggle"><input type="checkbox" aria-label="Mute spoken replies" prop:checked=move||voice_muted.get() on:change=move|event|{let muted=event_target::<web_sys::HtmlInputElement>(&event).checked();voice_muted.set(muted);if let Some(storage)=web_sys::window().and_then(|window|window.local_storage().ok().flatten()){let _=storage.set_item("ayra_voice_muted",if muted{"true"}else{"false"});}}/>"Mute spoken replies"</label><small>"Browser voice support is real; no fake audio state."</small></div></Show>
                <section class="ayra-panel-output">
                    <div class="agent-output-heading"><span>"AGENT OUTPUT"</span></div>
                    {move||{
                        let mut history=messages.get().into_iter().take(8).collect::<Vec<_>>();
                        history.reverse();
                        let system_events=events.get();
                        if history.is_empty()&&system_events.is_empty()&&streaming_reply.get().is_empty(){
                            match history_status.get().as_str(){
                                "loaded"=>view!{<p>"No agent output yet."</p>}.into_any(),
                                "no_project"=>view!{<p>"Select a project to view conversation history."</p>}.into_any(),
                                "error"=>view!{<p role="alert">"Conversation history unavailable. See the status message."</p>}.into_any(),
                                _=>view!{<p>"Loading conversation history..."</p>}.into_any()
                            }
                        }else{
                            view!{
                                {history.into_iter().map(|message|{
                                    let created_at=message.created_at.clone();
                                    view!{
                                        <div class="system-event"><span>"YOU"</span><p>{message.user_text}</p></div>
                                        <div class="system-event"><span>"AYRA"</span><p>{message.reply_text}</p><small>{created_at}</small></div>
                                    }
                                }).collect_view()}
                                {system_events.into_iter().map(|event|view!{<div class="system-event"><span>{event.kind}</span><p>{event.text}</p><small>{event.timestamp}</small></div>}).collect_view()}
                            }.into_any()
                        }
                    }}
                    <Show when=move||!streaming_reply.get().is_empty() fallback=||()>
                        <div class="system-event" aria-live="off"><span>"AYRA"</span><p>{move||streaming_reply.get()}</p><small>"Streaming response"</small></div>
                    </Show>
                </section>
                <section class="ayra-panel-command ayra-composer-card">
                    <div class="ayra-typing-indicator" class:visible=move||matches!(ayra_action.get().as_str(),"Thinking"|"Replying live") aria-hidden=move||if matches!(ayra_action.get().as_str(),"Thinking"|"Replying live"){"false"}else{"true"} role="status" aria-label="AYRA is processing"><span></span></div>
                    <div class="ayra-context-bar"><select aria-label="Project selector" prop:value=move||selected_project.get() on:change=move|ev|{let value=event_target_value(&ev);if value=="__create__"{project_create_open.set(true);}else{selected_project.set(value.clone());messages.set(Vec::new());events.set(Vec::new());if let Some(storage)=web_sys::window().and_then(|w|w.local_storage().ok().flatten()){let _=storage.set_item("ayra_selected_project",&value);}load_project();}}><option value="">"Project"</option>{move||projects.get().into_iter().map(|project|view!{<option value={project.id.clone()}>{project.name}</option>}).collect_view()}<option value="__create__">"Create project…"</option></select></div>
                    <textarea id="ayra-task-input" class="ayra-composer-input" aria-label="Message AYRA" on:focus=move |_|voice_target.set("composer".to_owned()) placeholder="Message AYRA..." prop:value=move||task_title.get() on:input=move|ev|task_title.set(event_target_value(&ev)) on:keydown=move|ev|{if ev.key()=="Enter"&&!ev.shift_key(){ev.prevent_default();queue_task_callback.run(());}}></textarea>
                    <div class="ayra-composer-toolbar"><button type="button" title="Attach file" aria-label="Attach file" on:click=move |_|open_file_picker()>"+"</button><button type="button" title="Mic" aria-label="Microphone" on:click=move |_|start_voice()>"🎙"</button><button type="button" title="Zip export" aria-label="Export project ZIP" on:click=export_zip>"ZIP"</button><button type="button" class="send-button" title="Send or stop" on:click=move |_|queue_task_callback.run(())>"Send"</button></div>
                    <Show when=move||project_create_open.get() fallback=||()><div class="project-create"><input aria-label="New project name" prop:value=move||new_project_name.get() on:input=move|ev|new_project_name.set(event_target_value(&ev))/><button type="button" on:click=move|_|create_project_callback.run(())>"Create"</button></div></Show>
                    <input id="development-file-input" class="hidden-file-input" type="file" on:change=on_file_change/>
                </section>
            </aside>
        </div>
    }
}
