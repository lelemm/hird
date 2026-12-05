//! Shared project-root browser for desktop and Android.
use super::*;
use yaac_protocol::{FsTreeEntryKind, FsTreeResult, FsReadBytesResult, methods::names};

pub fn reason(state: &AppState, project: &str) -> Option<&'static str> {
    let Some(p) = state.project(project) else { return Some("Project unavailable") };
    if !state.hub.attached { return Some("Hub reconnecting") }
    let Some(t) = state.target(&p.target) else { return Some("Target unavailable") };
    if !t.entry.enabled { return Some("Target off") }
    if !t.connected() { return Some("Offline") }
    if !t.entry.state.daemon.as_ref().is_some_and(|d| d.file_view && d.file_bytes) {
        return Some("Target cannot browse image files yet")
    }
    None
}

fn safe_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':', '\0'])
}
fn image(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| matches!(ext.to_ascii_lowercase().as_str(), "png"|"jpg"|"jpeg"|"webp"))
}
#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub directory: bool,
    pub size: Option<u64>,
}
pub struct Browser {
    pub project: String,
    target: yaac_protocol::TargetId,
    root: String,
    pub path: Vec<String>,
    pub entries: Vec<Entry>,
    pub note: Option<String>,
    pub pending: Option<RpcId>,
    read: Option<Reading>,
}
struct Reading { path: String, size: u64, etag: Option<String>, bytes: Vec<u8> }
impl Browser {
    pub(crate) fn fixture(p:&yaac_core::projects::Project)->Self {
        Self {project:p.id.clone(),target:p.target.clone(),root:p.folder.clone(),path:vec![],pending:None,read:None,note:None,
            entries:vec![
                Entry{name:"icon.png".into(),directory:false,size:Some(15482)},
                Entry{name:"logo.webp".into(),directory:false,size:Some(32894)},
                Entry{name:"assets".into(),directory:true,size:None},
                Entry{name:"public".into(),directory:true,size:None},
                Entry{name:".github".into(),directory:true,size:None},
                Entry{name:"src".into(),directory:true,size:None},
            ]}
    }

    pub fn open(client: &mut Client, id: &str) -> Result<Self,String> {
        if let Some(reason) = reason(&client.state,id) { return Err(reason.into()) }
        let p = client.state.project(id).ok_or("Project unavailable")?;
        if p.folder.trim().is_empty() { return Err("Project has no folder".into()) }
        let mut b = Self {project:id.into(),target:p.target.clone(),root:p.folder.clone(),path:vec![],entries:vec![],note:None,pending:None,read:None};
        b.list(client);
        Ok(b)
    }
    fn valid(&self, client: &Client) -> bool {
        reason(&client.state,&self.project).is_none() && client.state.project(&self.project).is_some_and(|p| p.target==self.target && p.folder==self.root)
    }
    fn list(&mut self, client: &mut Client) {
        self.entries.clear(); self.note=Some("Reading folder…".into());
        self.pending=Some(client.project_registration_request(&self.target,names::FS_TREE,&json!({"root":self.root,"path":self.path.join("/")})));
    }
    pub fn select(&mut self,client:&mut Client,name:&str) -> Result<(),String> {
        if !self.valid(client) || self.pending.is_some() { return Err("Folder unavailable".into()) }
        if name==".." {
            if self.path.pop().is_none() {return Err("Already at project root".into())}
            self.list(client); return Ok(())
        }
        let e=self.entries.iter().find(|e|e.name==name).ok_or("Entry unavailable")?;
        if !safe_name(name) {return Err("Invalid entry".into())}
        if e.directory {self.path.push(name.into());self.list(client);return Ok(())}
        let size=e.size.filter(|s|*s>0 && *s<=8*1024*1024).ok_or("Choose a nonempty image of at most 8 MiB")?;
        let path=self.path.iter().map(String::as_str).chain(std::iter::once(name)).collect::<Vec<_>>().join("/");
        self.read=Some(Reading{path,size,etag:None,bytes:Vec::with_capacity(size as usize)});
        self.request_page(client);
        Ok(())
    }
    fn request_page(&mut self, client:&mut Client) {
        let r=self.read.as_ref().unwrap();
        self.note=Some(format!("Reading image… {} / {} bytes",r.bytes.len(),r.size));
        self.pending=Some(client.project_registration_request(&self.target,names::FS_READ_BYTES,&json!({"root":self.root,"path":r.path,"offset":r.bytes.len()})));
    }
    pub fn tick(&mut self,client:&mut Client)->Option<Result<Option<Vec<u8>>,String>> {
        let id=self.pending.clone()?;
        let response=client.take_project_icon_response(id)?;
        self.pending=None;
        let result: Result<Option<Vec<u8>>,String>=(||{
            if !self.valid(client) {return Err("Project folder or connection changed".into())}
            let value=response?;
            if let Some(r)=self.read.as_mut() {
                let page:FsReadBytesResult=serde_json::from_value(value).map_err(|e|e.to_string())?;
                let bytes=STANDARD.decode(page.bytes).map_err(|e|e.to_string())?;
                if page.size!=r.size || page.offset!=r.bytes.len() as u64 || bytes.is_empty() || bytes.len()>CHUNK || r.bytes.len()+bytes.len()>r.size as usize || r.etag.as_ref().is_some_and(|e|e!=&page.etag) {return Err("Image changed or invalid page".into())}
                r.etag=Some(page.etag);
                r.bytes.extend(bytes);
                if r.bytes.len()==r.size as usize {self.note=None;return Ok(Some(self.read.take().unwrap().bytes))}
                self.request_page(client);
            } else {
                let list:FsTreeResult=serde_json::from_value(value).map_err(|e|e.to_string())?;
                self.entries=list.entries.into_iter().filter(|e|safe_name(&e.name) && (e.kind==FsTreeEntryKind::Dir || e.kind==FsTreeEntryKind::File && image(&e.name) && e.size.is_some())).map(|e|Entry{name:e.name,directory:e.kind==FsTreeEntryKind::Dir,size:e.size}).collect();
                self.entries.sort_by_key(|e|{let n=e.name.to_ascii_lowercase();(!matches!(n.as_str(),"assets"|"public"|".github") && !n.starts_with("icon.") && !n.starts_with("logo.") && !n.starts_with("favicon.") && !n.starts_with("mipmap-"),!e.directory,n)});
                self.note=list.truncated.then(||"Only the first entries are shown".into());
            }
            Ok(None)
        })();
        if let Err(e)=&result {self.note=Some(e.clone());self.read=None;}
        Some(result)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn names_and_formats() {
        for bad in ["..","a/../b","a\\b","C:",""] {assert!(!safe_name(bad));}
        assert!(safe_name("logo.PNG"));assert!(image("logo.PNG"));assert!(!image("logo.svg"));
    }
}
