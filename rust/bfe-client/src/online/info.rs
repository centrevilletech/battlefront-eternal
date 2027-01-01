//! Direct joins read bounded public metadata before signing a game hello.
//! Gameplay policy remains in bfeserver; the client checks its own content and
//! the engine's generated contract independently of the advertised digest.
use std::{io::Write,net::{TcpStream},path::{Path,PathBuf},time::{Duration,Instant}};
use serde::Deserialize;
use bfe_content::GameFamily;
use bfe_transport::{crypto::{Identity,random},layout::network_contract as contract};
use bfe_online::{browser::Spectators, declared::Statements};
#[derive(Deserialize)]
pub struct Server{
    pub id:String,pub protocol:usize,pub profile:String,pub simulation:String,pub content:String,pub query:String,
    /// The battle's gameplay fingerprint, as a 2005 server's reply names it beside `content`
    /// (which a server may set to a label of its own).
    #[serde(default)]pub fingerprint:String,
    #[serde(default)]pub name:String,
    #[serde(default,deserialize_with="Spectators::read")] pub spectators:Spectators,
    /// Set while the battle is over and the next one is announced (the end table).
    #[serde(default)]pub next:Option<NextBattle>,
    /// `"loading"` while the server loads its next battle (a rotation): the reply is the last
    /// battle's, `next` names the one loading when known (a released server sends no state).
    #[serde(default,deserialize_with="optional_text")]pub state:Option<String>,
    /// The map the server is loading, while it loads one.
    #[serde(rename="loadingMap",default,deserialize_with="optional_text")]pub loading_map:Option<String>,
    /// The server asks joining players for a password (only JSON `true` locks; a released
    /// server sends no such key).
    #[serde(default,deserialize_with="locked")]pub password:bool,
    /// The mods whose maps the server's rotation plays (absent on a server without mods): a
    /// battle on one of their maps is played from the player's copy of the server's version.
    #[serde(default,deserialize_with="bfe_online::mods::deserialize_server_mods")]pub mods:Vec<bfe_online::mods::ServerModInfo>,
    /// Server switch forbidding client-side cosmetic mods when `Some(false)`.
    #[serde(rename="allowClientMods",default,deserialize_with="optional_bool")]pub allow_client_mods:Option<bool>,
    /// What the reply names beside its query, read by a pass of its own over the reply's
    /// bytes (`Server::parse`; see `selection`), never by this reader.
    #[serde(skip)]pub statements:Statements,
}
pub use bfe_online::declared::NextBattle;
fn locked<'de,D:serde::Deserializer<'de>>(deserializer:D)->Result<bool,D::Error>{
    Ok(serde_json::Value::deserialize(deserializer)?==serde_json::Value::Bool(true))
}
fn optional_bool<'de,D:serde::Deserializer<'de>>(deserializer:D)->Result<Option<bool>,D::Error>{
    Ok(serde_json::Value::deserialize(deserializer)?.as_bool())
}
/// A text field a reply may leave out or fill with anything else, which is then not there.
fn optional_text<'de,D:serde::Deserializer<'de>>(deserializer:D)->Result<Option<String>,D::Error>{
    Ok(serde_json::Value::deserialize(deserializer)?.as_str().map(str::to_owned))
}
/// The server's words when a join without a password meets a locked server.
pub const NEEDS_PASSWORD:&str="This server needs a password.";
/// A locked server joined without a password: the join ends at its `/info` reply, before any
/// content is read or any handshake made, with the words the server itself would send, so the
/// prompt opens at once instead of after the battle has loaded.
pub fn asks_first(server:&Server,password:Option<&str>)->Option<&'static str>{
    (server.password&&password.is_none_or(str::is_empty)).then_some(NEEDS_PASSWORD)
}
/// The start of a join's error while the server loads its next battle: the join waits for it (as for
/// a battle announced next) rather than load the battle before, and says so if it waits too long.
pub const LOADING:&str="The server is loading its next battle";
/// Whether a join's error is a server loading its next battle ([`LOADING`]).
pub fn loading(error:&str)->bool{error.starts_with(LOADING)}
/// The join's error for a server loading its next battle, naming the map it gave: the server's own
/// text, shown to the player, so printable characters only and at most 32 of them.
fn loading_error(map:Option<&str>)->String{
    let map:String=map.unwrap_or_default().chars().filter(|c|!c.is_control()).take(32).collect();
    let map=if map.trim().is_empty(){String::new()}else{format!(" ({})",map.trim())};
    format!("{LOADING}{map}. Try again in a moment.")
}
impl Server{
    /// The server is loading its next battle (a rotation): its reply is the battle before's.
    pub fn loading(&self)->bool{self.state.as_deref()==Some("loading")}
    // Discovery is connection-time HTTP only. Bound the body before parsing
    // so an endpoint cannot make the native admission buffer unbounded.
    pub fn read(address:&str)->Result<Self,String>{
        if address.len()>255||address.bytes().any(|b|b.is_ascii_control()){return Err("invalid server address".into());}
        let deadline=Instant::now()+Duration::from_secs(3);let addresses=bfe_transport::resolve::address(address,deadline).map_err(|e|format!("cannot resolve server: {e}"))?;let mut socket=None;
        for target in addresses{let left=deadline.saturating_duration_since(Instant::now());if left.is_zero(){break;}if let Ok(s)=TcpStream::connect_timeout(&target,left){socket=Some(s);break;}}
        let mut socket=socket.ok_or("cannot reach server information endpoint")?;socket.set_write_timeout(Some(Duration::from_secs(5))).map_err(|e|e.to_string())?;
        // One write: a request split over several segments can be answered and closed before its
        // end arrives, which resets the connection.
        let request=format!("GET /info HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nAccept: application/json\r\n\r\n");
        socket.write_all(request.as_bytes()).map_err(|e|format!("{INTERRUPTED}: {e}"))?;
        let bytes=bfe_transport::tcp::read_reply(&mut socket,Instant::now()+Duration::from_secs(5),131072)
            .map_err(|e|if e.kind()==std::io::ErrorKind::InvalidData{"server information exceeds bounds".into()}else{format!("{INTERRUPTED}: {e}")})?;
        let body=response(&bytes)?;let info=Server::parse(&body)?;
        info.validate()?;Ok(info)
    }
    /// A reply's bytes as the released reader reads them, and what the reply names beside its
    /// query, read from the same bytes by a pass of its own that cannot fail.
    pub fn parse(body:&[u8])->Result<Self,String>{
        let mut info:Server=serde_json::from_slice(body).map_err(|e|format!("invalid server information: {e}"))?;
        info.statements=Statements::read(body);Ok(info)
    }
    pub fn validate(&self)->Result<(),String>{
        self.identity()?;
        if self.protocol!=contract::PROTOCOL||self.profile!=contract::PROFILE||self.simulation!=contract::SIMULATION{return Err(version_mismatch(&self.simulation));}
        if self.query.len()>2048||self.content.len()>128||self.fingerprint.len()>128||self.name.len()>400{return Err("invalid server information".into());}Ok(())
    }
    // The identity announced here pins the subsequent signed UDP handshake.
    // It is not inferred from the address or the server display name.
    pub fn identity(&self)->Result<[u8;32],String>{
        if self.id.len()!=64||!self.id.bytes().all(|b|b.is_ascii_hexdigit()){return Err("invalid server identity".into());}
        let mut id=[0;32];for (i,value)in id.iter_mut().enumerate(){*value=u8::from_str_radix(&self.id[i*2..i*2+2],16).map_err(|_|"invalid server identity")?;}Ok(id)
    }
    /// Hash the client's prepared files for the active battle advertised by this session.
    pub fn local_fingerprint(&self, root: &Path, family: GameFamily) -> Result<String, String> {
        if family == GameFamily::Swbf2 {
            let selected = bfe_content::mission::Query::parse(&self.query);
            if selected.get("family") != family.as_str() || selected.get("map").is_empty()
                || selected.get("mission").is_empty() {
                return Err("the server did not select a prepared 2005 mission".into());
            }
        }
        let files = bfe_content::files::DirFiles::from_resolved_root(root, family);
        bfe_content_native::fingerprint::hash_for_family(&files, family, &self.query)
    }
    // The advertised content is only a comparison target. Calling code must
    // compute the local fingerprint and send that value, including mismatches.
    pub fn hello(content:&str,name:&str)->Vec<u8>{
        let name=name.chars().filter(|c|!c.is_control()).take(32).collect::<String>();
        serde_json::to_vec(&serde_json::json!({"protocol":contract::PROTOCOL,"profile":contract::PROFILE,"simulation":contract::SIMULATION,"content":content,"name":name})).expect("bounded client hello")
    }
    // The hello of a join that sits a 2004 battle out: the released fields with
    // no content, and the request to sit out, which no released client sends.
    pub fn sit_out_hello(name:&str)->Vec<u8>{
        let name=name.chars().filter(|c|!c.is_control()).take(32).collect::<String>();
        serde_json::to_vec(&serde_json::json!({"protocol":contract::PROTOCOL,"profile":contract::PROFILE,"simulation":contract::SIMULATION,"content":null,"name":name,"sitOut":true})).expect("bounded client hello")
    }
}
// Which side is behind, in the player's words. Simulation names end in their revision.
pub fn version_mismatch(server_simulation:&str)->String{
    let number=|s:&str|s.rsplit('-').next().and_then(|n|n.parse::<u32>().ok());
    match (number(server_simulation),number(contract::SIMULATION)){
        (Some(theirs),Some(ours))if theirs<ours=>format!("This server runs an older version of Battlefront Eternal (simulation {theirs}, this game is {ours}). It can be joined once the server updates."),
        (Some(theirs),Some(ours))if theirs>ours=>format!("This server runs a newer version of Battlefront Eternal (simulation {theirs}, this game is {ours}). Update the game to join it."),
        _=>"This server runs another version of Battlefront Eternal. Update the game, or wait for the server to update.".into(),
    }
}
// The signed handshake is authoritative. HTTP discovery metadata may have
// changed between loading the map and opening the authenticated connection.
pub fn authenticated(bytes:&[u8])->Result<(),String>{
    #[derive(Deserialize)]struct Hello<'a>{protocol:usize,profile:&'a str,simulation:&'a str}
    let hello:Hello=serde_json::from_slice(bytes).map_err(|_|"invalid authenticated server contract")?;
    if hello.protocol!=contract::PROTOCOL||hello.profile!=contract::PROFILE||hello.simulation!=contract::SIMULATION{return Err(version_mismatch(hello.simulation));}Ok(())
}
fn response(bytes:&[u8])->Result<Vec<u8>,String>{
    let at=bytes.windows(4).position(|b|b==b"\r\n\r\n").ok_or("invalid HTTP information response")?;
    if at>16384{return Err("HTTP information headers exceed bounds".into());}
    let header=std::str::from_utf8(&bytes[..at]).map_err(|_|"invalid HTTP information headers")?;
    let status=header.lines().next().unwrap_or("").split_whitespace().nth(1);if status!=Some("200"){return Err("server information request failed".into());}
    let body=&bytes[at+4..];let chunked=header.lines().any(|line|line.split_once(':').is_some_and(|(k,v)|k.eq_ignore_ascii_case("transfer-encoding")&&v.trim().eq_ignore_ascii_case("chunked")));
    if !chunked{return Ok(body.to_vec());}
    // Node may stream /info rather than declaring Content-Length. Decode only
    // bounded chunks, and never treat trailing HTTP bytes as another JSON body.
    let mut out=Vec::with_capacity(body.len());let mut cursor=0;
    loop{
        let line=body[cursor..].windows(2).position(|v|v==b"\r\n").ok_or("truncated HTTP chunk")?;
        let text=std::str::from_utf8(&body[cursor..cursor+line]).map_err(|_|"invalid HTTP chunk size")?;
        let size=usize::from_str_radix(text.split(';').next().unwrap_or(""),16).map_err(|_|"invalid HTTP chunk size")?;cursor+=line+2;if size==0{break;}
        let end=cursor.checked_add(size).filter(|end|*end<=body.len().saturating_sub(2)).ok_or("truncated HTTP chunk")?;
        if &body[end..end+2]!=b"\r\n"{return Err("invalid HTTP chunk terminator".into());}out.extend_from_slice(&body[cursor..end]);cursor=end+2;
    }Ok(out)
}
// Errors of Server::read that mean nothing answered at that address.
pub fn unreachable(error:&str)->bool{error.starts_with("cannot resolve server")||error.starts_with("cannot reach server")}
const INTERRUPTED:&str="server information interrupted";
// Errors worth another try in a moment: nothing answered, or the connection broke off (a server
// changing battle or restarting). A server that answered with something else has said its piece.
pub fn transient(error:&str)->bool{unreachable(error)||error.starts_with(INTERRUPTED)||error=="invalid HTTP information response"}
// Profiles survive process restarts. Platform application data, rather than
// the executable directory, gives ordinary launches the same durable key.
pub fn default_identity()->Result<PathBuf,String>{
    let base=std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(||std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(||std::env::var_os("HOME").map(|v|PathBuf::from(v).join(".local/share"))).ok_or("identity path required")?;
    Ok(base.join("battlefront-eternal").join("identity.key"))
}
// Key creation is exclusive so simultaneous windows cannot overwrite a
// profile. A partial or invalid key requires an explicit user-side repair.
pub fn identity(path:&Path)->Result<Identity,String>{
    match bfe_content::files::read_file(path, 32){
        Ok(bytes)=>{let seed=bytes.as_slice().try_into().map_err(|_|"invalid identity seed file")?;return Ok(Identity::from_seed(seed));},
        Err(e)if e.kind()==std::io::ErrorKind::NotFound=>{},Err(e)=>return Err(format!("cannot read identity: {e}")),
    }
    if let Some(parent)=path.parent().filter(|p|!p.as_os_str().is_empty()){std::fs::create_dir_all(parent).map_err(|e|e.to_string())?;}
    let seed=random::<32>().map_err(|e|e.to_string())?;let mut options=std::fs::OpenOptions::new();options.write(true).create_new(true);
    #[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.mode(0o600);}
    // A simultaneous window may have created the same profile. Read that key;
    // neither overwrite it nor silently replace an invalid identity file.
    match options.open(path){Ok(mut file)=>{file.write_all(&seed).map_err(|e|e.to_string())?;file.sync_all().map_err(|e|e.to_string())?;Ok(Identity::from_seed(seed))},Err(e)if e.kind()==std::io::ErrorKind::AlreadyExists=>{
        let bytes=bfe_content::files::read_file(path,32).map_err(|e|format!("cannot read identity: {e}"))?;
        Ok(Identity::from_seed(bytes.as_slice().try_into().map_err(|_|"invalid identity seed file")?))
    },Err(e)=>Err(format!("cannot save identity: {e}"))}
}
#[cfg(test)]mod tests{
    #[test]
    fn a_relay_only_join_fails_without_udp_credentials() {
        let unsupported = serde_json::from_value(serde_json::json!({
            "username":"test", "credential":"test",
            "urls":["turns:example.invalid:443","turn:example.invalid:3478?transport=tcp"]
        })).unwrap();
        for credentials in [Err("unavailable".into()), Ok(unsupported)] {
            assert!(super::open_player_relay(credentials).err().unwrap().contains("Always Use Relay"));
        }
    }
    // The password rides in the hello as `password` only when the player gave one;
    // otherwise the hello is the one a released server always read.
    #[test]
    fn a_join_hello_carries_the_password_only_when_one_was_given() {
        let hello=super::Server::hello("bfe-content-sha256-x","Pilot");
        assert_eq!(super::with_password(hello.clone(),None),hello);
        assert_eq!(super::with_password(hello.clone(),Some("")),hello);
        let mut sent:serde_json::Value=serde_json::from_slice(&super::with_password(hello.clone(),Some("hunter2"))).unwrap();
        assert_eq!((sent["password"].as_str(),sent["name"].as_str()),(Some("hunter2"),Some("Pilot")));
        // The password is the only difference: every other field and value is the released hello's.
        sent.as_object_mut().unwrap().remove("password");
        assert_eq!(sent,serde_json::from_slice::<serde_json::Value>(&hello).unwrap());
    }
    // A locked server's reply (only JSON true locks; a released server sends no key) ends a join
    // that has no password before any content or handshake, in the server's own words.
    // A check is the join's own hello, flagged: nothing more, nothing less.
    #[test]
    fn a_password_check_is_the_joins_hello_flagged_as_a_check() {
        let hello=super::with_password(super::Server::hello("bfe-content-sha256-x","Pilot"),Some("hunter2"));
        let checked:serde_json::Value=serde_json::from_slice(&super::checked_hello(&hello)).unwrap();
        let mut plain:serde_json::Value=serde_json::from_slice(&hello).unwrap();
        plain["check"]=true.into();
        assert_eq!(checked,plain);
    }

    #[test]
    fn a_locked_reply_asks_for_the_password_before_anything_loads() {
        let reply=|lock:&str|format!(r#"{{"id":"{}","protocol":1,"profile":"p","simulation":"s","content":"c","query":"q"{lock}}}"#,"ab".repeat(32));
        let locked=super::Server::parse(reply(r#","password":true"#).as_bytes()).unwrap();
        assert!(locked.password);
        assert_eq!(super::asks_first(&locked,None),Some(super::NEEDS_PASSWORD));
        assert_eq!(super::asks_first(&locked,Some("")),Some(super::NEEDS_PASSWORD));
        assert_eq!(super::asks_first(&locked,Some("hunter2")),None);
        for open in ["", r#","password":false"#, r#","password":"yes""#] {
            let server=super::Server::parse(reply(open).as_bytes()).unwrap();
            assert!(!server.password && super::asks_first(&server,None).is_none());
        }
        assert!(crate::online::info::NEEDS_PASSWORD.contains("needs a password"), "the prompt's reader knows these words");
    }
    // A server's /info reply, seeded: plain and chunked replies of a valid
    // body, then truncated, bit-flipped, with chunk sizes no server writes,
    // oversized headers, another status, another version or a malformed
    // identity. Every reply is read or refused with a message.
    #[test]
    fn a_seeded_info_reply_is_read_or_refused() {
        struct Rng(u32);
        impl Rng {
            fn next(&mut self) -> u32 { let mut x = self.0; x ^= x << 13; x ^= x >> 17; x ^= x << 5; self.0 = x; x }
            fn below(&mut self, n: u32) -> u32 { self.next() % n }
        }
        let body = |id: &str, simulation: &str| format!(r#"{{"id":"{id}","protocol":{},"profile":"{}","simulation":"{simulation}","content":"c","query":"map=nab2&side=rep","name":"Test"}}"#,
            super::contract::PROTOCOL, super::contract::PROFILE);
        let good = "ab".repeat(32);
        let bodies = [body(&good, super::contract::SIMULATION), body(&good, "bfe-sim-1"), body(&good, "bfe-sim-99999"),
            body(&"ab".repeat(31), super::contract::SIMULATION), body(&"zz".repeat(32), super::contract::SIMULATION),
            body(&format!("{}\u{e9}", "a".repeat(63)), super::contract::SIMULATION)];
        let chunked = |body: &str, sizes: &[String]| {
            let mut out = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
            let mut at = 0;
            for size in sizes {
                let n = usize::from_str_radix(size.split(';').next().unwrap_or(""), 16).unwrap_or(3).min(body.len() - at);
                out.extend(format!("{size}\r\n").bytes());
                out.extend(&body.as_bytes()[at..at + n]);
                out.extend(b"\r\n");
                at += n;
            }
            out.extend(format!("{:x}\r\n", body.len() - at).bytes());
            out.extend(&body.as_bytes()[at..]);
            out.extend(b"\r\n0\r\n\r\n");
            out
        };
        let mut r = Rng(0x1f0_5eed);
        let (mut read, mut refused) = (0, 0);
        for _ in 0..4000 {
            let body = &bodies[if r.below(3) == 0 { r.below(bodies.len() as u32) as usize } else { 0 }];
            let mut reply = match r.below(4) {
                0 => format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes(),
                1 => chunked(body, &[]),
                2 => {
                    let odd = ["5", "1;x=y", "ffffffffffffffffffff", "-1", "", "zz", "7fffffff", "10"];
                    chunked(body, &[odd[r.below(odd.len() as u32) as usize].to_string(), "3".into()])
                }
                _ => format!("HTTP/1.1 {} X\r\n{}\r\n\r\n{body}", [200, 500, 301, 204][r.below(4) as usize],
                    "X-Pad: a".repeat(1 + r.below(3000) as usize)).into_bytes(),
            };
            match r.below(5) {
                0 => { let keep = r.below(reply.len() as u32 + 1) as usize; reply.truncate(keep); }
                1 => for _ in 0..1 + r.below(6) { let at = r.below(reply.len() as u32) as usize; reply[at] ^= 1 << r.below(8); },
                _ => {}
            }
            match super::response(&reply).and_then(|bytes| super::Server::parse(&bytes)).and_then(|server| server.validate()) {
                Ok(()) => read += 1,
                Err(message) => { assert!(!message.is_empty()); refused += 1; }
            }
        }
        assert!(read > 500 && refused > 1000, "read {read}, refused {refused}");
    }
    #[test]
    fn scripted_session_requires_its_explicit_family_map_and_mission() {
        let mut server = super::Server {
            id: String::new(), protocol: 0, profile: String::new(), simulation: String::new(),
            content: "advertised".into(), fingerprint: String::new(), query: String::new(), name: String::new(), next: None,
            state: None, loading_map: None,
            spectators: Spectators::Unavailable, password: false, mods: Vec::new(), allow_client_mods: None, statements: Default::default(),
        };
        for query in ["?map=vale&mission=dawn", "?family=swbf2&mission=dawn", "?family=swbf2&map=vale",
            "?family=swbf1&family=swbf2&map=vale&mission=dawn"] {
            server.query = query.into();
            assert_eq!(server.local_fingerprint(std::path::Path::new(""), bfe_content::GameFamily::Swbf2),
                Err("the server did not select a prepared 2005 mission".into()));
        }
    }

    use super::*;
    // A sit-out names each mod the battle needs by how the player holds it: ready (the
    // server's files, prepared, here under another id), not prepared yet, another version,
    // or not installed.
    #[test]fn each_needed_mod_is_named_with_how_the_player_holds_it(){
        use super::super::sitout::Held;
        let mods=std::env::temp_dir().join(format!("bfe-needed-{}",random::<8>().unwrap().iter().map(|b|format!("{b:02x}")).collect::<String>()));
        let [a,b,c,d,e]=["a","b","c","d","e"].map(|h|h.repeat(64));
        for (id,sha,prepared) in [("copy-of-ready",&a,true),("unprepared",&c,false),("another",&b,true)]{
            let record=serde_json::json!({"id":id,"name":id,"version":"1","game":"swbf2","kinds":["map"],"archiveSha256":sha,"archiveBytes":10,"preparedGeneration":3});
            std::fs::create_dir_all(mods.join(id)).unwrap();
            std::fs::write(mods.join(id).join(bfe_content::mods::MOD_RECORD_FILE),record.to_string()).unwrap();
            if prepared{std::fs::create_dir_all(mods.join(id).join("prepared/3")).unwrap();}
        }
        let server:Vec<bfe_online::mods::ServerModInfo>=serde_json::from_value(serde_json::json!([
            {"id":"ready","name":"Ready One","contentHash":a,"replaces":true,"game":"swbf2"},
            {"id":"unprepared","name":"Unprepared One","contentHash":c,"replaces":true,"game":"swbf2"},
            {"id":"another","name":"Another One","contentHash":d,"replaces":true,"game":"swbf2"},
            {"id":"absent","name":"Absent One","contentHash":e,"replaces":true,"game":"swbf2"}])).unwrap();
        let needs=needed_mods_in(&mods,&server,GameFamily::Swbf2,"swbf2/qq1","?map=swbf2/qq1&side=rep&era=cw&mode=con&mission=qq1c_con");
        let held:Vec<(&str,Held)>=needs.iter().map(|n|(n.name.as_str(),n.held)).collect();
        assert_eq!(held,[("Ready One",Held::Ready),("Unprepared One",Held::NotPrepared),("Another One",Held::OtherVersion),("Absent One",Held::No)]);
        let _=std::fs::remove_dir_all(&mods);
    }
    // One rule for both games: a battle whose map the player has not prepared
    // is sat out. A 2004 battle without it asks for that role in a hello that
    // is otherwise the released one with no content; with the map the join is
    // the released one, reading the map for its fingerprint.
    #[test]fn a_2004_battle_whose_map_is_not_prepared_is_sat_out_and_one_whose_map_is_goes_on_as_released(){
        let dir=std::env::temp_dir().join(format!("bfe-sit-2004-{}",random::<8>().unwrap().iter().map(|b|format!("{b:02x}")).collect::<String>()));
        let token="5eed0000000000000000000000000000";
        let server:Server=serde_json::from_value(serde_json::json!({"id":"ab".repeat(32),"protocol":3,"profile":"p","simulation":"s","content":"c",
            "query":format!("?map=kam1&side=cw&ai=enhanced&seed=1&match={token}")})).unwrap();
        // Only the 2005 game prepared.
        std::fs::create_dir_all(GameFamily::Swbf2.content_dir(&dir).join("maps").join("kam1")).unwrap();
        let mut selection=server.selection().unwrap();
        let hello:serde_json::Value=serde_json::from_slice(&join_hello(&dir,&server,&mut selection,"Pilot",bfe_family::Gate::BUILT).unwrap()).unwrap();
        assert!(selection.family==GameFamily::Swbf1&&selection.sits_out());
        assert_eq!(selection.join,Some(super::super::match2005::Expected{mode:"conquest".into(),map:"kam1".into(),token:token.into(),content:None,data:None}));
        assert_eq!(hello,serde_json::json!({"protocol":contract::PROTOCOL,"profile":contract::PROFILE,"simulation":contract::SIMULATION,
            "content":null,"name":"Pilot","sitOut":true}));
        assert!(!dir.join("maps").exists(),"a battle sat out reads no content");
        // The map prepared (an unreadable one here): the released join, which reads it for the fingerprint.
        std::fs::create_dir_all(dir.join("maps").join("kam1")).unwrap();
        std::fs::write(dir.join("maps").join("kam1").join("map.json"),b"{").unwrap();
        let mut selection=server.selection().unwrap();
        assert!(join_hello(&dir,&server,&mut selection,"Pilot",bfe_family::Gate::BUILT).is_err());
        assert!(!selection.sits_out()&&selection.join.is_none());
        let _=std::fs::remove_dir_all(&dir);
    }
    // A 2004 join sends the released digest as released and, beside it, its play digest and parts,
    // which an earlier server ignores; the hello stays far inside the handshake's bound.
    #[test]fn a_2004_join_sends_its_play_digest_beside_the_released_one(){
        let dir=std::env::temp_dir().join(format!("bfe-play-2004-{}",random::<8>().unwrap().iter().map(|b|format!("{b:02x}")).collect::<String>()));
        let server:Server=serde_json::from_value(serde_json::json!({"id":"ab".repeat(32),"protocol":3,"profile":"p","simulation":"s","content":"c",
            "query":"?map=kam1&side=rep&match=5eed0000000000000000000000000000"})).unwrap();
        for (path,text) in [("maps/kam1/map.json",r#"{"name":"kam1","mission":{"name":"kam1c","sides":["rep","cis"]}}"#),
            ("common/common.json",r#"{"strings":{"a":"Ammo"}}"#),("sides/rep/units.json",r#"{"units":{"rep_trooper":{"label":"Trooper","health":300}}}"#)]{
            let path=dir.join(path);std::fs::create_dir_all(path.parent().unwrap()).unwrap();std::fs::write(path,text).unwrap();
        }
        let mut selection=server.selection().unwrap();
        let bytes=join_hello(&dir,&server,&mut selection,"Pilot",bfe_family::Gate::BUILT).unwrap();
        let hello:serde_json::Value=serde_json::from_slice(&bytes).unwrap();
        let files=bfe_content::files::DirFiles::new(&dir,GameFamily::Swbf1);
        assert_eq!(hello["content"],serde_json::json!(bfe_content_native::fingerprint::hash(&files,&server.query).unwrap()));
        assert_eq!(hello["play"],bfe_content_native::fingerprint::play::hello_field(&files,&server.query).unwrap());
        assert!(hello["play"]["digest"].as_str().unwrap().starts_with(bfe_content_native::fingerprint::play::PREFIX));
        assert!(bytes.len()+64<bfe_transport::layout::limits::MAX_HELLO,"{} bytes",bytes.len());
        let _=std::fs::remove_dir_all(&dir);
    }
    fn answer(from:&str,kind:&str,payload:serde_json::Value)->String{serde_json::json!({"from":from,"type":kind,"payload":payload.to_string()}).to_string()}
    #[test]fn a_listed_join_loads_the_battle_the_server_names_not_a_stale_listing(){
        let id="ab".repeat(32);let nonces=vec!["1".repeat(32)];
        let stale="?map=nab2&side=all&match=00000000000000000000000000000000";
        let running="?map=tat1&side=rep&match=11111111111111111111111111111111";
        let text=answer(&id,"answer",serde_json::json!({"udp":1,"nonce":nonces[0],"candidates":[],"battle":running}));
        let named=answered_battle(&text,&id,&nonces).unwrap();
        assert_eq!(battle_to_load(stale,&named).as_deref(),Some(running));
        // Between battles: wait for the announced one.
        let text=answer(&id,"candidate",serde_json::json!({"udp":1,"nonce":nonces[0],"candidates":[],"battle":stale,"next":running}));
        assert_eq!(battle_to_load(stale,&answered_battle(&text,&id,&nonces).unwrap()),None);
        // An older server names no battle: the listing's stays.
        let text=answer(&id,"answer",serde_json::json!({"udp":1,"nonce":nonces[0],"candidates":[]}));
        assert_eq!(battle_to_load(stale,&answered_battle(&text,&id,&nonces).unwrap()).as_deref(),Some(stale));
        // Not an answer to our offer, or not from this server.
        assert!(answered_battle(&answer(&id,"answer",serde_json::json!({"nonce":"2".repeat(32),"battle":running})),&id,&nonces).is_none());
        assert!(answered_battle(&answer(&"cd".repeat(32),"answer",serde_json::json!({"nonce":nonces[0],"battle":running})),&id,&nonces).is_none());
    }
    #[test]fn a_refusal_is_judged_by_the_battle_the_server_names(){
        // The client loaded the stale battle the list named and was refused. The listing still
        // names that battle, the server names another: that is a battle change to follow
        // (the rejoin probe's rule is "changed when the server's query differs from the loaded").
        let loaded="?map=nab2&side=all&match=00000000000000000000000000000000";
        let mut server:Server=serde_json::from_value(serde_json::json!({"id":"ab".repeat(32),"protocol":3,"profile":"p","simulation":"s","content":"c","query":loaded})).unwrap();
        let id="ab".repeat(32);let nonces=vec!["1".repeat(32)];
        let reply=|text:&str|probe_reply(text,&id,&nonces);
        // Silence and a next-only reply cannot confirm the listing. A legacy reply can.
        assert!(matches!(probe_answer(None),Err(PrepareError::Failed(_))));
        let next=answer(&id,"answer",serde_json::json!({"nonce":nonces[0],"next":"?map=swbf2/tat2"}));
        assert!(matches!(probe_answer(reply(&next)),Err(PrepareError::Failed(_))));
        let reject=answer(&id,"reject",serde_json::json!({"udp":1,"nonce":nonces[0],"reason":"local"}));
        assert_eq!(probe_answer(reply(&reject)),Err(PrepareError::Refused(bfe_online::rendezvous::Refusal::Local.message().into())));
        let legacy=answer(&id,"answer",serde_json::json!({"udp":1,"nonce":nonces[0]}));
        server.take_answer(probe_answer(reply(&legacy)).unwrap());
        assert_eq!(server.query,loaded);
        let changed=answer(&id,"answer",serde_json::json!({"udp":1,"nonce":nonces[0],"battle":"?map=tat1&match=11111111111111111111111111111111"}));
        server.take_answer(probe_answer(reply(&changed)).unwrap());
        assert_ne!(server.query,loaded);
        // The server names the loaded battle itself: a real content mismatch.
        let same=answer(&id,"answer",serde_json::json!({"udp":1,"nonce":nonces[0],"battle":loaded}));
        server.take_answer(probe_answer(reply(&same)).unwrap());
        assert_eq!(server.query,loaded);
    }
    // Between battles a signalling answer names two battles; both are this build's to join
    // (a 2005 battle is played or sat out), or the join is refused before the wait.
    #[test]fn both_battles_of_an_answer_are_checked(){
        let listing="?map=tat2&side=all&match=00000000000000000000000000000000";
        let server:Server=serde_json::from_value(serde_json::json!({"id":"ab".repeat(32),"protocol":3,"profile":"p","simulation":"s","content":"c","query":listing})).unwrap();
        let supported="?map=tat2&side=all&match=11111111111111111111111111111111";
        let qualified="?map=swbf2/tat2&side=all&match=11111111111111111111111111111111";
        let answer=|battle:&str,next:&str|AnsweredBattle{battle:Some(battle.into()),next:Some(next.into())};
        assert_eq!(server.check_answer(&answer(listing,supported)),Ok(()));
        assert_eq!(server.check_answer(&answer(qualified,supported)),Ok(()));
        let padded = format!("?map={}swbf2%2Fmoon", "+".repeat(40));
        assert_eq!(server.check_answer(&answer(&padded,supported)),Ok(()));
        for current in ["?map=mods/one", "?map=swbf1/one"] {
            assert!(server.check_answer(&answer(current,supported)).is_ok());
        }
        assert_eq!(server.check_answer(&answer(supported,qualified)),Ok(()));
        assert!(server.check_answer(&answer(supported,"?map=swbf9/tat2&match=11111111111111111111111111111111")).is_err());
        // The listing's statements stand for the listing's own battle only.
        let mut listed=server;listed.statements=Statements::read(br#"{"battle":{"family":"swbf9"}}"#);
        assert!(listed.check_answer(&answer(listing,supported)).is_err());
        assert_eq!(listed.check_answer(&answer(supported,supported)),Ok(()));
    }
    // A listed server is ready for the next battle only once a listing has named this
    // build's version: a server that names the match while its listing is missing or
    // unreadable is never ready, and another version ends the wait at once.
    #[test]fn listed_readiness_needs_a_listing_that_names_this_version(){
        use super::super::rotation::Answer;
        // The server names the match at every probe; the listing answers in turn.
        let wait=|answers:Vec<Listed>|{
            let stop=std::sync::atomic::AtomicBool::new(false);
            let mut answers=answers.into_iter();
            listed_match_wait(&stop,&mut |_|answers.next(),&mut ||Some(true),Duration::from_millis(300))
        };
        // No listing, or none that can be read, throughout: never ready.
        assert_eq!(wait(vec![Listed::Unknown;8]),Answer::Decided(false));
        assert_eq!(wait(Vec::new()),Answer::Decided(false));
        // A listing with this build's version, before or after the server named the match: ready.
        assert_eq!(wait(vec![Listed::Unknown,Listed::Same]),Answer::Decided(true));
        assert_eq!(wait(vec![Listed::Same]),Answer::Decided(true));
        // Another version: final.
        let other=version_mismatch("bfe-sim-1");
        assert_eq!(wait(vec![Listed::Other(other.clone())]),Answer::Mismatch(other));
        // A server that does not name the match is not ready, whatever its listing says.
        let stop=std::sync::atomic::AtomicBool::new(false);
        assert_eq!(listed_match_wait(&stop,&mut |_|Some(Listed::Same),&mut ||Some(false),Duration::from_millis(300)),Answer::Decided(false));
    }
    #[test]fn the_next_battle_is_read_from_the_end_table_information(){
        let base=r#""id":"x","protocol":3,"profile":"p","simulation":"s","content":"c","query":"?map=nab2""#;
        let during:Server=serde_json::from_str(&format!(r#"{{{base},"next":{{"query":"?map=hot1&side=imp","delayMs":4200}}}}"#)).unwrap();
        assert_eq!(during.next.map(|n|n.query).as_deref(),Some("?map=hot1&side=imp"));
        let playing:Server=serde_json::from_str(&format!("{{{base}}}")).unwrap();
        assert!(playing.next.is_none());
    }
    // A server loading its next battle answers with the battle before's reply, its state loading and
    // the battle it loads as `next`. A join stops at that reply, reading no content and making no
    // handshake, with an error the join waits on (`app::battle`: as for a battle announced next).
    #[test]fn a_join_meeting_a_server_loading_its_next_battle_stops_at_the_reply_and_waits(){
        let body=format!(r#"{{"id":"{}","protocol":{},"profile":"{}","simulation":"{}","content":"c","query":"?map=nab2","next":{{"query":"?map=kas2&match=ab","delayMs":0}},"state":"loading","loadingMap":"kas2"}}"#,
            "ab".repeat(32),contract::PROTOCOL,contract::PROFILE,contract::SIMULATION);
        let reply=Server::parse(body.as_bytes()).unwrap();
        assert!(reply.loading());
        assert_eq!(reply.loading_map.as_deref(),Some("kas2"));
        assert_eq!(reply.next.as_ref().map(|n|n.query.as_str()),Some("?map=kas2&match=ab"));
        let ready=Server::parse(br#"{"id":"x","protocol":3,"profile":"p","simulation":"s","content":"c","query":"?map=nab2"}"#).unwrap();
        assert!(!ready.loading(),"a ready server's reply has no state");
        // A state or map of another kind than text is not there, and the rest of the reply reads.
        let odd=Server::parse(br#"{"id":"x","protocol":3,"profile":"p","simulation":"s","content":"c","query":"?map=nab2","state":1,"loadingMap":{}}"#).unwrap();
        assert!(!odd.loading() && odd.loading_map.is_none());
        // The map the server names is shown printable and short.
        assert_eq!(loading_error(Some("kas2\n\u{1b}[31m")),format!("{LOADING} (kas2[31m). Try again in a moment."));
        assert_eq!(loading_error(Some(&"x".repeat(100))),format!("{LOADING} ({}). Try again in a moment.","x".repeat(32)));
        assert_eq!(loading_error(Some(" \n")),format!("{LOADING}. Try again in a moment."));
        let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address=listener.local_addr().unwrap().to_string();
        let served=std::thread::spawn(move||{
            let (mut stream,_)=listener.accept().unwrap();
            let (mut request,mut n)=([0u8;1024],0);
            while !request[..n].windows(4).any(|w|w==b"\r\n\r\n"){n+=std::io::Read::read(&mut stream,&mut request[n..]).unwrap();}
            let answer=format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
            std::io::Write::write_all(&mut stream,answer.as_bytes()).unwrap();
        });
        // No library and no identity at these paths: a join that went past the reply would fail on them.
        let root=std::env::temp_dir().join("bfe-loading-join-absent");
        let error=match prepare(&address,&root,&root.join("identity"),"Pilot",None,None,bfe_family::Gate::BUILT){
            Err(PrepareError::Failed(error))=>error,
            Err(PrepareError::Refused(error))=>panic!("refused: {error}"),
            Ok(_)=>panic!("the join went on against a server loading its next battle"),
        };
        served.join().unwrap();
        assert!(loading(&error),"{error}");
        assert!(error.contains("(kas2)"),"{error}");
        assert!(!transient(&error),"a loading server answered: the join waits on it by name, not as a silence");
    }
    #[test]fn a_broken_or_refused_connection_is_worth_another_try(){
        assert!(transient("cannot reach server information endpoint"));
        assert!(transient(&format!("{INTERRUPTED}: Connection reset by peer (os error 104)")));
        assert!(transient("invalid HTTP information response"));
        assert!(!transient("server information request failed"));
        assert!(!transient(&version_mismatch("bfe-sim-1")));
    }
    #[test]fn version_refusal_says_which_side_is_behind(){
        let ours:u32=contract::SIMULATION.rsplit('-').next().unwrap().parse().unwrap();
        assert!(version_mismatch(&format!("bfe-sim-{}",ours-1)).contains("older version"));
        assert!(version_mismatch(&format!("bfe-sim-{}",ours+1)).contains("Update the game"));
        assert!(version_mismatch("unknown").contains("another version"));
    }
    // Rehearsal probe (not run by default): joins the listed server BFE_PROBE_SERVER through the
    // master at BFE_MASTER_URL with content BFE_PROBE_CONTENT, exactly as JOIN does, and reports the path.
    #[test]#[ignore]fn relay_probe(){
        let id=std::env::var("BFE_PROBE_SERVER").expect("BFE_PROBE_SERVER");let content=std::env::var("BFE_PROBE_CONTENT").expect("BFE_PROBE_CONTENT");
        let key=std::env::temp_dir().join(format!("bfe-probe-{}.key",std::process::id()));
        let started=std::time::Instant::now();
        let (server,_,mut endpoint)=super::prepare_listed(&id,Path::new(&content),&key,"PROBE",None,bfe_family::Gate::BUILT,&mut |_|{}).expect("prepare");
        eprintln!("PROBE prepared {} in {} ms",server.name,started.elapsed().as_millis());
        // The client pumps the endpoint only once the battle has loaded: BFE_PROBE_LOAD_MS stands for that load.
        let load=std::env::var("BFE_PROBE_LOAD_MS").ok().and_then(|v|v.parse::<u64>().ok()).unwrap_or(0);
        std::thread::sleep(Duration::from_millis(load));let started=std::time::Instant::now();
        while !endpoint.ready(){
            endpoint.pump(&mut |_,_,_,_|{}).expect("pump");
            assert!(started.elapsed()<Duration::from_secs(40),"PROBE FAILED: {:?}",endpoint.waiting_reason());
            std::thread::sleep(Duration::from_millis(2));
        }
        eprintln!("PROBE CONNECTED via {:?} after {} ms",endpoint.path(),started.elapsed().as_millis());
        let _=std::fs::remove_file(key);
    }
    #[test]fn bounded_http_body_handles_content_length_and_chunks(){
        assert_eq!(response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap(),b"{}");
        assert_eq!(response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n{\r\n1\r\n}\r\n0\r\n\r\n").unwrap(),b"{}");
        assert!(response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffff\r\n{}").is_err());
        assert!(response(b"HTTP/1.1 404 Not Found\r\n\r\n{}").is_err());
    }
}

// Resolve discovery, content identity and transport candidates before creating
// a visible window. The endpoint remains nonblocking during window admission.
// `expected` is the identity an internet listing named for this server: an
// endpoint that answers with another identity is not the listed server.
// A battle the reply names that this build will not join is a `Refused` error: final for
// the match, as another address of the same server names the same battle. `gate` decides
// whether a 2005 battle is played or sat out.
pub fn prepare(address:&str,root:&Path,path:&Path,name:&str,password:Option<&str>,expected:Option<&str>,gate:bfe_family::Gate)->Result<(Server,super::selection::Selection,Box<bfe_transport::endpoint::Endpoint>),PrepareError>{
    prepare_for_role(address,root,path,name,password,expected,false,gate)
}

pub fn prepare_for_role(address:&str,root:&Path,path:&Path,name:&str,password:Option<&str>,expected:Option<&str>,watch:bool,gate:bfe_family::Gate)->Result<(Server,super::selection::Selection,Box<bfe_transport::endpoint::Endpoint>),PrepareError>{
    let server=Server::read(address)?;
    if expected.is_some_and(|id|!id.eq_ignore_ascii_case(&server.id)){return Err("The server at the listed address is not the listed server. Refresh the list and try again.".to_string().into());}
    if let Some(words)=asks_first(&server,password){return Err(PrepareError::Refused(words.to_string()));}
    // A server loading its next battle answers with the battle before: nothing is read or sent for
    // that one (the caller waits for the next, see `loading`).
    if server.loading(){
        return Err(PrepareError::Failed(loading_error(server.loading_map.as_deref())));
    }
    // The battle's game, and the next one's while it is announced, before any content.
    let mut selection=server.selection().map_err(PrepareError::Refused)?;
    // A TCP /info reply alone cannot carry the game. Check UDP before loading
    // content or asking for a password check, so an unforwarded game port can
    // still be reached through signalling. A lost first probe gets a retry.
    if let Some(path) = expected.and_then(|_| address.parse().ok()) {
        if [600, 1_400].into_iter().all(|ms| bfe_online::relay_ping::game_ping(path, Duration::from_millis(ms)).is_none()) {
            return Err(PrepareError::Failed("cannot reach server game port".into()));
        }
    }
    // Held while the hello is read from it.
    let held=session_root_held(root,&server,&selection);
    let root=&held.root;
    let hello=with_password(role_hello(root,&server,&mut selection,name,gate,watch)?,password);
    // A locked server says whether the typed password is right before anything loads.
    if server.password{check_password(address,path,&server,&hello)?;}
    let endpoint=Box::new(bfe_transport::endpoint::Endpoint::connect(address,identity(path)?,server.identity()?,&hello).map_err(|e|e.to_string())?);
    Ok((server,selection,endpoint))
}

/// How long the password check waits for the server's answer; without one the join goes on as
/// before (the server still refuses a wrong password once the battle opens its connection).
pub const CHECK_WAIT:Duration=Duration::from_secs(4);
/// The server's answer to a right password in a check (bfe-server's `PASSWORD_ACCEPTED`).
pub const PASSWORD_ACCEPTED:&str="Password accepted.";

/// The join's hello as a password check: the same fields (the password among them), flagged
/// `"check": true`, which the server answers by closing it instead of admitting it.
pub fn checked_hello(hello:&[u8])->Vec<u8>{
    let Ok(serde_json::Value::Object(mut fields))=serde_json::from_slice::<serde_json::Value>(hello) else{return hello.to_vec()};
    fields.insert("check".into(),serde_json::Value::Bool(true));
    serde_json::to_vec(&fields).unwrap_or_else(|_|hello.to_vec())
}

/// Asks a locked server whether the hello's password is right, before anything loads: a handshake
/// of its own (fresh keys, the hello sealed to the server's pinned identity as in any join) whose
/// hello is flagged as a check; the server answers it with its close and keeps nothing. "Password
/// accepted." lets the join go on; any other refusal ("Wrong password.", a version) ends it here,
/// in its own words, within a second; no answer in [`CHECK_WAIT`] leaves the join as before.
pub fn check_password(address:&str,path:&Path,server:&Server,hello:&[u8])->Result<(),PrepareError>{
    let mut endpoint=bfe_transport::endpoint::Endpoint::connect(address,identity(path)?,server.identity()?,&checked_hello(hello)).map_err(|e|e.to_string())?;
    let Err(error)=endpoint.establish(CHECK_WAIT,&mut |_,_,_,_|{}) else{return Ok(())};
    let answer=endpoint.failure(error);
    if answer.contains(PASSWORD_ACCEPTED)||!answer.starts_with("server closed connection"){return Ok(());}
    Err(PrepareError::Refused(answer))
}

/// The server's mods the battle of `selection` needs (`mods_needed_for`), each as the player
/// holds it: a sit-out the server gives a join whose files differ names those the player does
/// not hold ready, not the player's copy of the game (docs/mods-internals.md "Online").
pub fn needed_mods(server:&Server,selection:&super::selection::Selection)->Vec<super::sitout::NeededMod>{
    let mods=crate::desktop_paths::current_desktop_paths().user_data.join("mods");
    needed_mods_in(&mods,&server.mods,selection.family,&selection.map,&selection.query)
}

/// [`needed_mods`] of the server's `server_mods` for the battle of `map` and `query`, with the
/// player's mods installed in `mods_dir`: ready when the server's version is installed (under
/// any id) and prepared; not prepared yet when it is installed but not prepared, or prepared
/// before an update; another version when the server's id holds other files; else not installed.
pub fn needed_mods_in(mods_dir:&Path,server_mods:&[bfe_online::mods::ServerModInfo],family:GameFamily,map:&str,query:&str)->Vec<super::sitout::NeededMod>{
    use super::sitout::{Held,NeededMod};
    let mission=bfe_content::mods::query_mission_id(query);
    let needed=bfe_online::mods::mods_needed_for(server_mods,map,mission.as_deref());
    if needed.is_empty(){return Vec::new();}
    let records=bfe_content::mods::scan_installed_records(mods_dir).unwrap_or_default();
    needed.iter().map(|m|{
        let wanted=m.as_server_mod();
        let own=records.iter().find(|r|r.id==m.id&&r.game==family);
        let held=match bfe_content::mods::server_copy(&records,family,&wanted){
            Some(copy) if copy.active_prepared_dir(mods_dir).is_some()=>Held::Ready,
            Some(_)=>Held::NotPrepared,
            None=>match own{
                Some(record) if wanted.same_files(record)=>Held::NotPrepared,
                Some(_)=>Held::OtherVersion,
                None=>Held::No,
            },
        };
        NeededMod{id:m.id.clone(),name:m.name.clone(),held,coming:None}
    }).collect()
}

/// The gameplay fingerprint of the battle a reply names: its `fingerprint`, else its `content`
/// when that is one (a released 2005 server names it there only).
fn battle_fingerprint(server:&Server)->Option<&str>{
    [server.fingerprint.as_str(),server.content.as_str()].into_iter().find(|text|text.starts_with("bfe-content-sha256-"))
}

/// The root a join's battle is played from (laid out as the library at `root`): the player's
/// installed copies of the server's mods (the same files under any id, enabled here or not),
/// composed in the server's order with its choices, plus the player's own enabled cosmetic-only
/// replacement mods where the server allows client mods, else the library. A player's
/// simulation-affecting mod the server does not play is never read, and an unmodded server
/// with no mods installed reads nothing more (docs/mods-internals.md "Online"). Of the roots a
/// 2005 battle can be played from (with the player's looks, without them, the library alone),
/// the first whose gameplay fingerprint is the server's is taken.
pub fn session_root(root:&Path,server:&Server,selection:&super::selection::Selection)->std::path::PathBuf{
    session_root_held(root,server,selection).root
}

/// [`session_root`], held from the moment it is composed for as long as the join keeps it
/// (`bfe_content::mods::hold_overlay`): no prune or trim takes it while the battle reads it.
pub fn session_root_held(root:&Path,server:&Server,selection:&super::selection::Selection)->bfe_content::mods::HeldRoot{
    let unheld=|root:&Path|bfe_content::mods::HeldRoot{root:root.to_path_buf(),hold:None};
    if selection.map.is_empty(){return unheld(root);}
    let mods=crate::desktop_paths::current_desktop_paths().user_data.join("mods");
    let allow_client=server.allow_client_mods!=Some(false);
    if server.mods.is_empty()&&(!allow_client||!mods.join(bfe_content::mods::MOD_STATE_FILE).is_file()){
        return unheld(root);
    }
    let offered:Vec<bfe_content::mods::ServerMod<'_>>=server.mods.iter().map(bfe_online::mods::ServerModInfo::as_server_mod).collect();
    let map=selection.map.rsplit('/').next().unwrap_or(&selection.map);
    // The server composes its battle on the world its mission plays: the same one is read here.
    let mission=bfe_content::mods::query_mission_id(&selection.query);
    let plain=bfe_content::mods::session_battle_root_held(&mods,root,selection.family,map,mission.as_deref(),&offered,allow_client,None);
    if selection.family!=GameFamily::Swbf2{return plain;}
    let digest=|root:&Path|{
        let query=bfe_family::swbf2::content_query(&selection.query,map)?;
        let files=bfe_content::files::DirFiles::from_resolved_root(GameFamily::Swbf2.content_dir(root),GameFamily::Swbf2);
        let manifest=bfe_content_native::fingerprint::manifest_for_family(&files,GameFamily::Swbf2,&query).ok()?;
        bfe_content_native::fingerprint::manifest_hash(&manifest).ok()
    };
    // The player's own mods that play this battle as the game does keep their looks: the root
    // with them is taken only when its gameplay fingerprint is the one without them.
    let looks=mission.filter(|_|allow_client).map(|mission|bfe_content::mods::session_battle_root_with_looks_held(&mods,root,selection.family,map,Some(&mission),&offered,allow_client,None)).filter(|looks|looks.root!=plain.root);
    let Some(wanted)=battle_fingerprint(server) else{
        return match looks{
            Some(looks) if digest(&plain.root).is_some_and(|a|digest(&looks.root).is_some_and(|b|a==b))=>looks,
            _=>plain,
        };
    };
    let library=(plain.root!=root).then(||unheld(root));
    if looks.is_none()&&library.is_none(){return plain;}
    // The first whose fingerprint is the server's: with the looks, without them, the library.
    if let Some(looks)=looks.filter(|looks|digest(&looks.root).as_deref()==Some(wanted)){return looks;}
    if digest(&plain.root).as_deref()==Some(wanted){return plain;}
    library.filter(|library|digest(&library.root).as_deref()==Some(wanted)).unwrap_or(plain)
}

/// Whether a join plays the battle of `family` on `map`: this build plays that
/// game and the player prepared the map. One rule for both games: a battle
/// without it is sat out, reading none of that game's content.
pub fn plays_battle(root:&Path,family:GameFamily,map:&str,gate:bfe_family::Gate)->bool{
    gate.plays(family)&&family.content_dir(root).join("maps").join(map).join("map.json").is_file()
}

/// The hello of a join, for the battle the server's fresh reply names. A 2004
/// battle sends the released hello with the released fingerprint of its query.
/// A 2005 match sends the hello that names the match (its mode, qualified map
/// and token), the record revisions this build reads and the fingerprint of its
/// 2005 content folder, so that the server gives the battle role, or no
/// fingerprint, for the sit-out role: a client whose gate does not open the
/// 2005 game, or that lacks the map, reads no 2005 content and sits the battle
/// out. A 2004 battle whose map the player has not prepared (a player with
/// only the 2005 game) is sat out the same way: its hello asks for that role.
/// The selection keeps the match a sitting-out join asks for, and a 2005
/// match's for the check of the signed answer.
pub fn join_hello(root:&Path,server:&Server,selection:&mut super::selection::Selection,name:&str,gate:bfe_family::Gate)->Result<Vec<u8>,String>{
    role_hello(root, server, selection, name, gate, false)
}

fn role_hello(root: &Path, server: &Server, selection: &mut super::selection::Selection,
    name: &str, gate: bfe_family::Gate, watch: bool) -> Result<Vec<u8>, String> {
    if watch && server.spectators.unavailable() { return Err("This server does not offer spectator slots.".into()); }
    let scores = watch && server.spectators == Spectators::Scores;
    let hello = battle_hello(root, server, selection, name, gate, scores)?;
    if !watch { return Ok(hello); }
    let mut fields: serde_json::Value = serde_json::from_slice(&hello).map_err(|e|e.to_string())?;
    fields["spectate"] = if scores || selection.sits_out() { "scores" } else { "world" }.into();
    serde_json::to_vec(&fields).map_err(|e|e.to_string())
}

fn battle_hello(root: &Path, server: &Server, selection: &mut super::selection::Selection,
    name: &str, gate: bfe_family::Gate, scores: bool) -> Result<Vec<u8>, String> {
    use bfe_family::GameFamily;
    let token=bfe_content::mission::Query::parse(&server.query).get("match").to_string();
    if selection.family==GameFamily::Swbf1{
        if scores || !selection.map.is_empty()&&!plays_battle(root,GameFamily::Swbf1,&selection.map,gate){
            selection.join=Some(super::match2005::Expected{mode:bfe_family::CONQUEST.into(),map:selection.map.clone(),token,content:None,data:None});
            return Ok(Server::sit_out_hello(name));
        }
        // Both digests from one read of each file: the same bytes, read once.
        let disk=bfe_content::files::DirFiles::new(root,GameFamily::Swbf1);
        let files=bfe_content::files::Recorder::new(&disk);
        let hash=bfe_content_native::fingerprint::hash(&files,&server.query)?;
        let play=bfe_content_native::fingerprint::play::hello_field(&files,&server.query).ok();
        return Ok(with_play(Server::hello(&hash,name),play));
    }
    let query=bfe_family::swbf2::content_query(&server.query,&selection.map).ok_or("invalid Battlefront II battle query")?;
    let folder=GameFamily::Swbf2.content_dir(root);
    // The digest offered is computed once, from files read once: the scene is
    // later loaded from those same bytes (`Selection::pinned`).
    let mut data=None;
    let content=match !scores && plays_battle(root,GameFamily::Swbf2,&selection.map,gate){
        true=>{
            let disk=bfe_content::files::DirFiles::from_resolved_root(&folder,GameFamily::Swbf2);
            let recorder=bfe_content::files::Recorder::new(&disk);
            let (digest,told)=bfe_content_native::fingerprint::compare::describe(&recorder,&query)?;
            data=Some(told);
            selection.pinned=Some(std::sync::Arc::new(recorder.pinned()));
            Some(digest)
        }
        false=>None,
    };
    let expected=super::match2005::Expected{mode:selection.mode.clone(),map:GameFamily::Swbf2.qualify(&selection.map),token,content,data};
    let hello=super::match2005::hello(&expected,name);
    selection.join=Some(expected);
    Ok(hello)
}

/// A 2004 join's hello with its play digest and parts (`fingerprint::play::hello_field`): a server
/// of this version admits a copy whose released digest differs (a copy in another language) when
/// its play digest is the battle's, and names the parts that differ when it refuses; an earlier
/// server ignores the field.
pub fn with_play(hello:Vec<u8>,play:Option<serde_json::Value>)->Vec<u8>{
    let Some(play)=play else{return hello};
    let Ok(serde_json::Value::Object(mut fields))=serde_json::from_slice::<serde_json::Value>(&hello) else{return hello};
    fields.insert("play".into(),play);
    serde_json::to_vec(&fields).unwrap_or(hello)
}

/// A join's hello with the server's password, when the player gave one (`password`,
/// at most 64 characters). The hello travels inside the transport's encrypted
/// handshake; a server without a password ignores the field.
pub fn with_password(hello:Vec<u8>,password:Option<&str>)->Vec<u8>{
    let Some(password)=password.filter(|p|!p.is_empty()) else{return hello};
    let Ok(serde_json::Value::Object(mut fields))=serde_json::from_slice::<serde_json::Value>(&hello) else{return hello};
    fields.insert("password".into(),serde_json::Value::String(password.chars().take(64).collect()));
    serde_json::to_vec(&fields).unwrap_or(hello)
}

/// Why `prepare` stopped.
#[derive(Clone,Debug,PartialEq,Eq)]
pub enum PrepareError{
    /// The reply names a battle this build will not join: a game it cannot play or does not
    /// know, two games, or a next battle it cannot load. Final for the match.
    Refused(String),
    /// Anything else (`transient` and `unreachable` tell what): another address may answer.
    Failed(String),
}
impl From<String> for PrepareError{fn from(error:String)->Self{Self::Failed(error)}}
impl std::fmt::Display for PrepareError{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{match self{Self::Refused(why)|Self::Failed(why)=>f.write_str(why)}}
}
// A listed server that names no direct address (relay policy "auto" or
// "always"): its information comes from the master's listing, and the paths to
// it from the master's signalling (hole punching, then the relayed address the
// server adds). `target` for later probes is "listed:<id>".
pub const LISTED:&str="listed:";
pub fn listed_server(master:&bfe_online::master::MasterClient,server_id:&str)->Result<(Server,bfe_online::browser::ServerEntry),String>{
    let listing=master.server_info(&server_id.to_ascii_lowercase()).map_err(|e|format!("The online service no longer lists this server ({e}). Refresh the list."))?;
    if !listing.id.eq_ignore_ascii_case(server_id){return Err("The online service listed another server under this identity. Refresh the list.".into());}
    let statements=listing.battle.as_ref().map(|battle|Statements{
        stated:battle.family.clone(),mode:Some(battle.mode.clone())
    }).unwrap_or_default();
    let server=Server{id:listing.id.clone(),protocol:listing.protocol.unwrap_or(0) as usize,profile:contract::PROFILE.to_string(),simulation:listing.simulation.clone().unwrap_or_default(),
        content:listing.content.clone().unwrap_or_default(),fingerprint:String::new(),query:listing.query.clone().unwrap_or_default(),name:listing.name.clone(),next:None,state:None,loading_map:None,spectators:listing.spectators,password:listing.password,mods:listing.mods.clone(),allow_client_mods:listing.allow_client_mods,statements};
    server.validate()?;Ok((server,listing))
}
// The battle a server's answer to our offer names ("battle"), and the next one while it is
// announced ("next"), when the answer is to one of our offers. A server that names none (an
// older one) leaves the listing's battle in force.
#[derive(Debug,Default,PartialEq)]
pub struct AnsweredBattle{pub battle:Option<String>,pub next:Option<String>}
pub fn answered_battle(text:&str,server_id:&str,nonces:&[String])->Option<AnsweredBattle>{
    #[derive(Deserialize)]struct Envelope{#[serde(default)]from:String,#[serde(rename="type",default)]kind:String,#[serde(default)]payload:String}
    #[derive(Deserialize)]struct Payload{#[serde(default)]nonce:String,#[serde(default)]battle:Option<String>,#[serde(default)]next:Option<String>}
    let envelope:Envelope=serde_json::from_str(text).ok()?;
    if !envelope.from.eq_ignore_ascii_case(server_id)||!matches!(envelope.kind.as_str(),"answer"|"candidate"){return None;}
    let payload:Payload=serde_json::from_str(&envelope.payload).ok()?;
    nonces.contains(&payload.nonce).then_some(AnsweredBattle{battle:payload.battle.filter(|q|!q.is_empty()),next:payload.next.filter(|q|!q.is_empty())})
}
// What a listed join loads: the battle the server names, never the listing's when they differ
// (the listing lags a battle change by a minute or more); None while the next battle is
// announced, to wait for it.
pub fn battle_to_load(listing:&str,answer:&AnsweredBattle)->Option<String>{
    if answer.next.is_some(){return None;}
    Some(answer.battle.clone().unwrap_or_else(||listing.to_string()))
}
// Asks a listed server through the master's signalling which battle it runs: one offer
// without candidates, its answer read for "battle".
fn listed_battle(master:&bfe_online::master::MasterClient,server_id:&str)->Result<AnsweredBattle,PrepareError>{
    use bfe_online::rendezvous::{self as rv,Signalling};
    let id=server_id.to_ascii_lowercase();
    let mut signalling=Signalling::open(master)?;
    let nonce=rv::new_nonce()?;signalling.send(&id,"offer",&rv::offer_payload(&nonce,&[]))?;
    let nonces=[nonce];let by=Instant::now()+Duration::from_secs(3);let mut answer=None;
    while answer.is_none()&&Instant::now()<by{
        match signalling.receive(Duration::from_millis(200)){
            Ok(Some(text))=>answer=probe_reply(&text,&id,&nonces),
            Ok(None)=>{},
            Err(_)=>break,
        }
    }
    signalling.close();
    probe_answer(answer)
}
fn probe_reply(text:&str,id:&str,nonces:&[String])->Option<Result<AnsweredBattle,PrepareError>>{
    if let Some(reason)=bfe_online::rendezvous::parse_refusal(text,id,nonces){
        return Some(Err(PrepareError::Refused(reason.message().into())));
    }
    answered_battle(text,id,nonces).map(Ok)
}
// Only a legacy reply naming neither battle leaves the listing in force.
// Silence or an announcement alone cannot establish the current battle.
fn probe_answer(reply:Option<Result<AnsweredBattle,PrepareError>>)->Result<AnsweredBattle,PrepareError>{
    match reply.transpose()?{
        Some(answer) if answer.battle.is_some()||answer.next.is_none()=>Ok(answer),
        _=>Err(PrepareError::Failed("Waiting for the server's current battle.".into())),
    }
}
// Rotation and rejoin probes: /info over HTTP for an address; for a listed server its
// listing, with the battle the server itself names through the master's signalling (the
// listing lags a battle change, so a refusal must not be judged by it).
pub fn read_target(target:&str)->Result<Server,PrepareError>{
    let discovery=|text:String|if text.starts_with("This server runs "){PrepareError::Refused(text)}else{PrepareError::Failed(text)};
    let Some(id)=target.strip_prefix(LISTED)else{return Server::read(target).map_err(discovery);};
    let player=bfe_online::identity::PlayerIdentity::load_or_create(&default_identity()?)?;
    let master=bfe_online::master::MasterClient::new(bfe_online::master::resolve_master_url(),player);
    let (mut server,_)=listed_server(&master,id).map_err(discovery)?;
    server.take_answer(listed_battle(&master,id)?);
    Ok(server)
}
impl Server{
    // The battle the server itself named replaces the listing's. The listing's summary and
    // rotation then describe another battle, so they no longer name its game.
    fn take_answer(&mut self,answer:AnsweredBattle){
        if let Some(battle)=answer.battle{
            if battle!=self.query{self.forget_listing();}
            self.query=battle;
        }
        self.next=answer.next.map(|query|NextBattle{query});
    }
    fn forget_listing(&mut self){
        self.statements=Statements::default();
        // Its fingerprint was the other battle's too.
        self.content.clear();
        self.fingerprint.clear();
    }
    /// The battle this reply names, resolved once before any content is read; refused for a
    /// game this build does not know, two games, or an announced next battle it cannot load.
    pub fn selection(&self)->Result<super::selection::Selection,String>{
        super::selection::select_reply(&self.query,&self.statements,self.next.as_ref().map(|n|n.query.as_str()))
    }
    // Both battles a signalling answer names while the server is between battles, checked as
    // `selection` checks a reply: the one it runs (with the listing's statements only when it
    // is the listing's battle) and the next.
    fn check_answer(&self,answer:&AnsweredBattle)->Result<(),String>{
        let query = answer.battle.as_deref().unwrap_or(&self.query);
        let empty = Statements::default();
        let statements = if query == self.query { &self.statements } else { &empty };
        statements.family(query, answer.next.as_deref()).map(drop)
    }
}
/// What a server's listing says of its version: this build's (the listing
/// read and validated), another (final), or nothing to go by: no listing, or
/// one that cannot be read.
#[derive(Clone,Debug,PartialEq,Eq)]
pub enum Listed{Same,Other(String),Unknown}
fn listed_version(master:&bfe_online::master::MasterClient,id:&str)->Listed{
    match listed_server(master,id){Ok(_)=>Listed::Same,Err(text)if text.starts_with("This server runs ")=>Listed::Other(text),Err(_)=>Listed::Unknown}
}
// Asks a listed server through the master's signalling, about once a second for up to two
// minutes, whether it already runs the match `token` names. Its listing may not carry the battle
// query (the master drops queries it does not know), so the listing cannot tell which battle;
// the signalling answer carries no version, so the listing's version contract is compared with
// this build's every five seconds: another version is final at once, and the server is ready
// only once a listing has named this build's version. Without one it is never ready.
pub fn listed_match_ready(server_id:&str,token:&str,stop:&std::sync::atomic::AtomicBool)->super::rotation::Answer{
    use super::rotation::Answer;
    let id=server_id.to_ascii_lowercase();
    let Ok(path)=default_identity()else{return Answer::Decided(false);};
    let _=identity(&path);
    let Ok(player)=bfe_online::identity::PlayerIdentity::load_or_create(&path)else{return Answer::Decided(false);};
    let master=bfe_online::master::MasterClient::new(bfe_online::master::resolve_master_url(),player);
    let mut listed:Option<Instant>=None;
    listed_match_poll(server_id,token,stop,&master,&mut |now|{
        if !now&&listed.is_some_and(|at|at.elapsed()<Duration::from_secs(5)){return None;}
        listed=Some(Instant::now());Some(listed_version(&master,&id))
    })
}
// `version(now)` reads the listing's version when it is due, or at once when `now`; None when
// it is not due.
fn listed_match_poll(server_id:&str,token:&str,stop:&std::sync::atomic::AtomicBool,master:&bfe_online::master::MasterClient,
    version:&mut dyn FnMut(bool)->Option<Listed>)->super::rotation::Answer{
    use bfe_online::rendezvous::{self as rv,Signalling};
    let id=server_id.to_ascii_lowercase();
    let mut signalling:Option<Signalling>=None;
    let answer=listed_match_wait(stop,version,&mut ||{
        if signalling.is_none(){signalling=Signalling::open(master).ok();}
        let Some(socket)=signalling.as_mut()else{std::thread::sleep(Duration::from_secs(1));return Some(false);};
        let Ok(nonce)=rv::new_nonce()else{return None;};
        if socket.send(&id,"matchProbe",&rv::match_probe_payload(token,&nonce)).is_err(){signalling=None;return Some(false);}
        let answer_by=Instant::now()+Duration::from_secs(1);let (mut ready,mut lost)=(false,false);
        while Instant::now()<answer_by&&!ready{
            match socket.receive(Duration::from_millis(100)){
                Ok(Some(text))=>ready=rv::is_match_ready(&text,&id,token,&nonce),
                Ok(None)=>{},
                Err(_)=>{lost=true;break;},
            }
        }
        if lost{signalling=None;}
        Some(ready)
    },Duration::from_secs(120));
    if let Some(s)=signalling.take(){s.close();}
    answer
}
// The wait for a listed server's next battle, until `timeout`: `version(now)` as above, and
// `named()` asks the server once whether it runs the match (None when it cannot be asked). The
// server is ready once it named the match and a listing named this build's version.
fn listed_match_wait(stop:&std::sync::atomic::AtomicBool,version:&mut dyn FnMut(bool)->Option<Listed>,
    named:&mut dyn FnMut()->Option<bool>,timeout:Duration)->super::rotation::Answer{
    use super::rotation::Answer;use std::sync::atomic::Ordering;
    let deadline=Instant::now()+timeout;
    let (mut same,mut ready)=(false,false);
    while Instant::now()<deadline&&!stop.load(Ordering::Acquire){
        match version(ready&&!same){
            Some(Listed::Other(text))=>return Answer::Mismatch(text),
            Some(Listed::Same)=>same=true,
            Some(Listed::Unknown)|None=>{}
        }
        if ready&&same{eprintln!("online join: the server runs the next battle");return Answer::Decided(true);}
        if ready{std::thread::sleep(Duration::from_millis(200));continue;}
        match named(){Some(answer)=>ready=answer,None=>return Answer::Decided(false)}
    }
    Answer::Decided(false)
}
// `on_battle` hears the battle the server names (the next one while it is announced), for the
// loading screen to show.
fn open_player_relay(credentials: Result<bfe_online::master::RelayCredentials, String>)
    -> Result<bfe_transport::endpoint::ClientRelay, String>
{
    const UNAVAILABLE: &str = "Always Use Relay is on, but no UDP relay is available.";
    let credentials = credentials.map_err(|_| UNAVAILABLE)?;
    let host = credentials.urls.iter().find_map(|url| {
        let host = url.strip_prefix("turn:")?;
        let host = match host.split_once('?') {
            Some((host, "transport=udp")) => host,
            Some(_) => return None,
            None => host,
        };
        host.rsplit_once(':')?.1.parse::<u16>().ok().filter(|p| *p != 0)?;
        Some(host)
    }).ok_or(UNAVAILABLE)?;
    let server = bfe_transport::resolve::address(host, Instant::now()+Duration::from_secs(3))
        .map_err(|_| UNAVAILABLE)?.find(std::net::SocketAddr::is_ipv4).ok_or(UNAVAILABLE)?;
    bfe_transport::endpoint::ClientRelay::open(server, &credentials.username, &credentials.credential)
        .map_err(|e| e.to_string())
}

pub fn prepare_listed(server_id:&str,root:&Path,path:&Path,name:&str,password:Option<&str>,gate:bfe_family::Gate,on_battle:&mut dyn FnMut(&str))->Result<(Server,super::selection::Selection,Box<bfe_transport::endpoint::Endpoint>),String>{
    prepare_listed_for_role(server_id,root,path,name,password,false,gate,Default::default(),on_battle)
}

pub fn prepare_listed_for_role(server_id:&str,root:&Path,path:&Path,name:&str,password:Option<&str>,spectate:bool,gate:bfe_family::Gate,cancelled:std::sync::Arc<std::sync::atomic::AtomicBool>,on_battle:&mut dyn FnMut(&str))->Result<(Server,super::selection::Selection,Box<bfe_transport::endpoint::Endpoint>),String>{
    use bfe_online::rendezvous::{self as rv,Candidate,Signalling};
    use std::net::{SocketAddr,UdpSocket};
    let check = || if cancelled.load(std::sync::atomic::Ordering::Acquire) {
        Err("The join was cancelled.".to_string())
    } else { Ok(()) };
    check()?;
    // The game identity first: it creates the key file in the game's format.
    let transport=identity(path)?;
    let player=bfe_online::identity::PlayerIdentity::load_or_create(path)?;
    let master=bfe_online::master::MasterClient::with_options(bfe_online::master::resolve_master_url(),player,
        Duration::from_secs(3),Duration::from_millis(250),bfe_online::MasterIpFamily::Any);
    let (mut server,listing)=listed_server(&master,server_id)?;
    check()?;
    if let Some(words)=asks_first(&server,password){return Err(words.to_string());}
    let id=listing.id.to_ascii_lowercase();
    if id.len()!=64||!id.bytes().all(|b|b.is_ascii_hexdigit()){return Err("invalid server identity".into());}
    let relay_only=bfe_online::relay_ping::always_relay();
    // A direct-only server answers an offer and opens its router for this player as the others
    // do; it never adds a relay, and the directory gives none for it.
    let direct_only=listing.relay_policy.as_deref()==Some("never");
    if direct_only&&relay_only{
        return Err("This server only accepts direct connections. Always Use Relay is on.".into());
    }
    // A rotation or query in the directory can predate the current battle. Only a game this
    // build does not know, or two games, end the join here: a 2005 battle is played or sat
    // out once the server names it, as the gate decides.
    if !matches!(listing.family_reading(),bfe_online::browser::FamilyReading::Known(_)){listing.declared_family()?;}
    let credentials=if direct_only{Err("this server is direct only".to_string())}else{master.relay_credentials(Some(&id))};
    check()?;
    let (sockets, offered, relay) = if relay_only {
        // A relay-only join never discovers or advertises a local or
        // reflexive address. Failure is final and cannot enter the direct arm.
        let relay = open_player_relay(credentials)?;
        let offered = vec![Candidate { address: relay.address(), kind: "relay" }];
        (Vec::new(), offered, Some(relay))
    } else {
        if let (false,Err(error))=(direct_only,&credentials){eprintln!("online join: no relay credentials ({error}); trying without them");}
        let stun_host=credentials.as_ref().ok().and_then(|c|rv::stun_from_turn_urls(&c.urls))
            .or_else(||if direct_only{rv::default_stun(&master)}else{Some(rv::DEFAULT_STUN.to_string())}).unwrap_or_default();
        let stun=bfe_transport::resolve::address(&stun_host,Instant::now()+Duration::from_secs(3)).ok().and_then(|mut a|a.find(SocketAddr::is_ipv4));
        let v4=UdpSocket::bind("0.0.0.0:0").map_err(|e|format!("cannot open UDP socket: {e}"))?;
        let mut offered=Vec::with_capacity(4);
        let port=v4.local_addr().map_err(|e|e.to_string())?.port();
        if let Some(stun)=stun{
            if let Some(ip)=rv::local_address(stun){offered.push(Candidate{address:SocketAddr::new(ip,port),kind:"host"});}
            match rv::reflexive(&v4,stun,Duration::from_secs(3)){
                Some(mapped)=>{if !offered.iter().any(|c|c.address==mapped){offered.push(Candidate{address:mapped,kind:"srflx"});}},
                None=>eprintln!("online join: no STUN answer from {stun_host}"),
            }
        }else{eprintln!("online join: cannot resolve STUN server {stun_host}");}
        let mut sockets=vec![v4];
        // IPv6 when this machine has a global address (no NAT to open there).
        if let Ok(v6)=UdpSocket::bind("[::]:0"){
            let global=rv::local_address("[2001:4860:4860::8888]:53".parse().map_err(|_|"bad address")?).filter(|ip|matches!(ip,std::net::IpAddr::V6(v)if v.segments()[0]&0xe000==0x2000));
            if let (Some(ip),Ok(local))=(global,v6.local_addr()){offered.push(Candidate{address:SocketAddr::new(ip,local.port()),kind:"host"});}
            sockets.push(v6);
        }
        (sockets, offered, None)
    };
    let relay_keep = relay.as_ref().map(|r| r.keepalive()).transpose().map_err(|e| e.to_string())?;
    let mut last_refresh = Instant::now();
    eprintln!("online join: offering {} candidates to {}",offered.len(),&id[..12]);
    check()?;
    let mut signalling=Signalling::open(&master).map_err(|e|format!("Cannot reach the online service to contact this server: {e}"))?;
    check()?;
    let nonce=rv::new_nonce()?;
    signalling.send(&id,"offer",&rv::offer_payload(&nonce,&offered))?;
    let mut nonces=vec![nonce];
    // The offer is sent again every 2.5 s until an answer: a server whose signalling socket is
    // reconnecting (as at a battle change) drops what arrives in between.
    // Between two battles the server is briefly unregistered and the master closes a socket that
    // offers to it: open a new one and offer again.
    // The answer also names the battle the server runs: that one is loaded, not the listing's.
    // While it names a next battle (end table), offer again until the server runs that one.
    let mut deadline=Instant::now()+Duration::from_secs(10);let mut first=None;let mut resend=Instant::now()+Duration::from_millis(2500);
    let mut between:Option<Instant>=None;
    while first.is_none()&&Instant::now()<deadline{
        check()?;
        if let Some(refresh) = &relay_keep {
            if last_refresh.elapsed() >= Duration::from_secs(10) {
                refresh();
                last_refresh = Instant::now();
            }
        }
        let mut lost=false;
        if Instant::now()>=resend{
            resend=Instant::now()+Duration::from_millis(2500);
            let nonce=rv::new_nonce()?;lost=signalling.send(&id,"offer",&rv::offer_payload(&nonce,&offered)).is_err();nonces.push(nonce);
            eprintln!("online join: no answer yet; offer sent again");
        }
        match signalling.receive(Duration::from_millis(200)){
            Ok(Some(text))=>{
                if let Some(reason)=rv::parse_refusal(&text,&id,&nonces){
                    signalling.close();
                    return Err(reason.message().into());
                }
                first=rv::parse_answer(&text,&id,&nonces);
                if first.is_some(){
                    let answer=answered_battle(&text,&id,&nonces).unwrap_or_default();
                    match battle_to_load(&server.query,&answer){
                        Some(battle)=>{
                            if battle!=server.query{eprintln!("online join: the list names another battle; loading the one the server runs");server.forget_listing();}
                            server.query=battle;
                        }
                        None=>{
                            // A battle this build will not join is refused now, not after the wait:
                            // the one the server runs as well as the next.
                            if let Err(error)=server.check_answer(&answer){signalling.close();return Err(error);}
                            // The battle is over and the next announced: wait for it (up to 90 s).
                            if between.is_none(){if let Some(next)=&answer.next{on_battle(next);}}
                            let since=*between.get_or_insert_with(||{eprintln!("online join: the server is between battles; waiting for the next one");Instant::now()});
                            if since.elapsed()<Duration::from_secs(90){
                                first=None;deadline=Instant::now()+Duration::from_secs(10);resend=Instant::now()+Duration::from_millis(1000);
                            }else if let Some(next)=answer.next{server.forget_listing();server.query=next;}
                        }
                    }
                }
            },
            Ok(None)=>{},
            Err(error)=>{eprintln!("online join: {error}");lost=true;},
        }
        if lost{
            std::thread::sleep(Duration::from_millis(500));
            check()?;
            if let Ok(again)=Signalling::open(&master){signalling=again;resend=Instant::now();}
        }
    }
    check()?;
    let Some(first)=first else{signalling.close();return Err("The server did not answer through the online service. It may have stopped or be busy; refresh the list and try again.".into());};
    // The battle the server answered with, before the keepalive, the content or the endpoint.
    let mut selection=match server.selection(){Ok(selection)=>selection,Err(error)=>{signalling.close();return Err(error);}};
    eprintln!("online join: answer with {} candidates",first.len());
    let (found,candidates)=std::sync::mpsc::channel();let (start,started)=std::sync::mpsc::channel();
    // The listed ports too: one may be forwarded for the game (UDP) and not for /info (TCP).
    let mut first=first;
    if direct_only{
        for path in listing.endpoints.iter().take(4).filter(|e|e.transport.as_deref().is_none_or(|t|t=="udp"))
            .filter_map(|e|Some(SocketAddr::new(bfe_online::direct::strip_host_brackets(&e.address).parse().ok()?,e.port))){
            if path.port()!=0&&!first.contains(&path){first.push(path);}
        }
    }
    for path in &first{let _=found.send(*path);}
    let alive=std::sync::Arc::new(());let watch=std::sync::Arc::downgrade(&alive);
    let keep=sockets.first().map(UdpSocket::try_clone).transpose().map_err(|e|e.to_string())?;
    let hello_offered=offered.clone();
    std::thread::Builder::new().name("bfe-rendezvous".into()).spawn(move||{
        // Until the handshake starts (after the battle loads), keep this
        // player's router mapping open toward the server's addresses; then
        // offer again so the server punches again, and pass on what follows.
        let mut known:Vec<SocketAddr>=first;let begun=Instant::now();let mut next_keep=Instant::now();let mut renewed=false;
        while !cancelled.load(std::sync::atomic::Ordering::Acquire)&&watch.upgrade().is_some()&&begun.elapsed()<Duration::from_secs(300){
            if !renewed&&started.try_recv().is_ok(){
                renewed=true;
                if let Ok(nonce)=rv::new_nonce(){if signalling.send(&id,"offer",&rv::offer_payload(&nonce,&hello_offered)).is_ok(){nonces.push(nonce);}}
            }
            if !renewed&&Instant::now()>=next_keep{
                next_keep=Instant::now()+Duration::from_secs(2);
                if let Some(refresh) = &relay_keep {
                    if last_refresh.elapsed() >= Duration::from_secs(10) {
                        refresh();
                        last_refresh = Instant::now();
                    }
                } else if let Some(keep) = &keep {
                    for path in known.iter().filter(|p|p.is_ipv4()){let _=keep.send_to(&[bfe_transport::layout::packet::PUNCH as u8,0,0,0,0,0,0,0,0],path);}
                }
            }
            match signalling.receive(Duration::from_millis(200)){
                Ok(Some(text))=>if let Some(paths)=rv::parse_answer(&text,&id,&nonces){
                    for path in paths{
                        if known.len()>=16||known.contains(&path){continue;}
                        known.push(path);
                        if found.send(path).is_err(){break;}
                    }
                },
                Ok(None)=>{},
                Err(error)=>{eprintln!("online join: {error}");break;},
            }
        }
        signalling.close();
    }).map_err(|e|e.to_string())?;
    // Held while the hello is read from it.
    let held=session_root_held(root,&server,&selection);
    let root=&held.root;
    let hello=with_password(role_hello(root,&server,&mut selection,name,gate,spectate)?,password);
    use bfe_transport::endpoint::{Endpoint, Rendezvous};
    let routes = Rendezvous { candidates, start: Some(start), alive };
    let endpoint = match relay {
        Some(relay) => Endpoint::relayed(relay, transport, server.identity()?, &hello, routes),
        None => Endpoint::rendezvous(sockets, transport, server.identity()?, &hello, routes),
    }.map_err(|e| e.to_string())?;
    Ok((server,selection,Box::new(endpoint)))
}
