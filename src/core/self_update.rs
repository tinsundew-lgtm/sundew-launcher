//! Fail-closed Ed25519 release updates. See UPDATE-SIGNING.md for trust bootstrap.
use std::{fs,io::{Read,Write},path::{Path,PathBuf},sync::{Arc,atomic::Ordering}};
use ed25519_dalek::{Signature,VerifyingKey};
use serde::{Deserialize,Serialize};
use sha2::{Digest,Sha256};
use super::install::InstallProgress;
const API:&str="https://api.github.com/repos/tinsundew-lgtm/sundew-launcher/releases/latest";
const ASSET:&str="LimeCraft-launcher-windows-x64.exe";
const MANIFEST:&str="LimeCraft-launcher-windows-x64.exe.manifest.json";
const SIGNATURE:&str="LimeCraft-launcher-windows-x64.exe.manifest.sig";
const MAX_PAYLOAD:u64=200*1024*1024;
const MAX_MANIFEST:u64=4096;
// Owner-provided 32-byte public key; never obtain a trust anchor from a release,
// runtime environment, or GitHub API.
const TRUSTED_UPDATE_KEY_HEX:&str="5883e196fef2c24c005f4ced176d3effe3c85d2c1dc0fe7c0b61e46dae6d488c";
#[derive(Clone,Debug)]pub struct Release {pub version:String,url:String,pub size:u64,evidence:SignedManifest}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedManifest {manifest:String,signature:String}
#[derive(Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {schema:String,version:String,artifact:String,size:u64,sha256:String}
#[derive(Deserialize)]struct ApiRelease{tag_name:String,draft:bool,prerelease:bool,assets:Vec<Asset>}
#[derive(Deserialize)]struct Asset{name:String,browser_download_url:String,size:u64}
fn version(s:&str)->Option<(u32,u32,u32)>{let mut p=s.strip_prefix('v').unwrap_or(s).split('.');let v=(p.next()?.parse().ok()?,p.next()?.parse().ok()?,p.next()?.parse().ok()?);if p.next().is_some(){None}else{Some(v)}}
fn trusted(url:&str)->bool {url.starts_with("https://github.com/tinsundew-lgtm/sundew-launcher/releases/download/") && !url.contains(['?','#'])}
fn asset_url(tag:&str,name:&str)->String{format!("https://github.com/tinsundew-lgtm/sundew-launcher/releases/download/{tag}/{name}")}
fn trusted_key(key:&str)->Result<VerifyingKey,String>{
    if key.is_empty(){return Err("Автообновление отключено: доверенный публичный ключ Ed25519 не настроен в этой сборке (UPDATE-SIGNING.md)".into());}
    let bytes:[u8;32]=hex::decode(key).map_err(|_|"Неверный публичный ключ Ed25519")?.try_into().map_err(|_|"Неверная длина публичного ключа Ed25519")?;
    VerifyingKey::from_bytes(&bytes).map_err(|_|"Неверный публичный ключ Ed25519".into())
}
fn verify_manifest(evidence:&SignedManifest,key:&str,current:&str)->Result<Manifest,String>{
    let key=trusted_key(key)?;
    if evidence.manifest.len() as u64>MAX_MANIFEST || evidence.signature.len()!=128{return Err("Неверный размер подписанного manifest".into());}
    let bytes=hex::decode(&evidence.signature).map_err(|_|"Неверная подпись Ed25519")?;
    let signature=Signature::from_slice(&bytes).map_err(|_|"Неверная подпись Ed25519")?;
    key.verify_strict(evidence.manifest.as_bytes(),&signature).map_err(|_|"Подпись обновления Ed25519 не подтверждена")?;
    let m:Manifest=serde_json::from_str(&evidence.manifest).map_err(|e|format!("Неверный manifest: {e}"))?;
    let v=version(&m.version).ok_or("Неверная версия manifest")?;
    if m.version!=format!("v{}.{}.{}",v.0,v.1,v.2) || v<=version(current).ok_or("Неверная текущая версия")?{return Err("Версия обновления не новее установленной".into());}
    if m.schema!="limecraft-update-v1" || m.artifact!=ASSET || m.size==0 || m.size>MAX_PAYLOAD || m.sha256.len()!=64 || !m.sha256.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)){return Err("Неверные поля подписанного manifest".into());}
    Ok(m)
}
fn bind_release(m:&Manifest,tag:&str,size:u64)->Result<(),String>{
    if m.version!=tag || m.size!=size{return Err("Релиз не соответствует подписанным версии/размеру".into());}Ok(())
}
fn client()->Result<reqwest::blocking::Client,String>{reqwest::blocking::Client::builder().user_agent(concat!("LimeCraft/",env!("CARGO_PKG_VERSION"))).timeout(std::time::Duration::from_secs(90)).build().map_err(|e|e.to_string())}
fn read_limited(reader:impl Read,limit:u64)->Result<Vec<u8>,String>{let mut bytes=Vec::new();reader.take(limit+1).read_to_end(&mut bytes).map_err(|e|e.to_string())?;if bytes.len() as u64>limit{return Err("Превышен размер метаданных обновления".into());}Ok(bytes)}
fn download_text(client:&reqwest::blocking::Client,url:&str,limit:u64)->Result<String,String>{
    let response=client.get(url).send().map_err(|e|e.to_string())?.error_for_status().map_err(|e|e.to_string())?;
    String::from_utf8(read_limited(response,limit)?).map_err(|e|e.to_string())
}
pub fn check()->Result<Option<Release>,String>{
    trusted_key(TRUSTED_UPDATE_KEY_HEX)?;
    let client=client()?;
    let r:ApiRelease=client.get(API).send().map_err(|e|e.to_string())?.error_for_status().map_err(|e|e.to_string())?.json().map_err(|e|e.to_string())?;
    if r.draft || r.prerelease || version(&r.tag_name).ok_or("Необычный номер релиза")?<=version(env!("CARGO_PKG_VERSION")).unwrap(){return Ok(None);}
    let find=|name:&str|->Result<&Asset,String>{
        let mut matches=r.assets.iter().filter(|a|a.name==name);
        let asset=matches.next().ok_or_else(||format!("В релизе нет {name}; SHA256 без Ed25519 не принимается"))?;
        if matches.next().is_some() || asset.browser_download_url!=asset_url(&r.tag_name,name) || !trusted(&asset.browser_download_url){return Err("Неверные файлы обновления".into());}Ok(asset)
    };
    let exe=find(ASSET)?;let manifest=find(MANIFEST)?;let signature=find(SIGNATURE)?;
    let evidence=SignedManifest{manifest:download_text(&client,&manifest.browser_download_url,MAX_MANIFEST)?,signature:download_text(&client,&signature.browser_download_url,128)?};
    let m=verify_manifest(&evidence,TRUSTED_UPDATE_KEY_HEX,env!("CARGO_PKG_VERSION"))?;
    bind_release(&m,&r.tag_name,exe.size)?;
    Ok(Some(Release{version:r.tag_name,url:exe.browser_download_url.clone(),size:exe.size,evidence}))
}
fn sha(path:&Path)->Result<String,String>{let mut f=fs::File::open(path).map_err(|e|e.to_string())?;let mut h=Sha256::new();let mut b=[0;65536];loop{let n=f.read(&mut b).map_err(|e|e.to_string())?;if n==0{break;}h.update(&b[..n]);}Ok(hex::encode(h.finalize()))}
fn no_links(path:&Path)->Result<(),String>{for p in path.ancestors(){if let Ok(m)=fs::symlink_metadata(p){
    #[cfg(windows)]{use std::os::windows::fs::MetadataExt;if m.file_attributes()&0x400!=0{return Err("Обновление через junction запрещено".into());}}
    if m.file_type().is_symlink(){return Err("Обновление через ссылку запрещено".into());}
}}Ok(())}
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {target:PathBuf,old_hash:String,data:PathBuf,evidence:SignedManifest}
fn verify_payload(reader:impl Read,m:&Manifest)->Result<(),String>{
    let mut reader=reader.take(m.size+1);let mut h=Sha256::new();let mut count=0u64;let mut b=[0;65536];
    loop{let n=reader.read(&mut b).map_err(|e|e.to_string())?;if n==0{break;}count+=n as u64;h.update(&b[..n]);}
    if count!=m.size || hex::encode(h.finalize())!=m.sha256{return Err("Обновление не соответствует подписанным SHA256/размеру".into());}Ok(())
}
fn verify_request(reader:impl Read,key:&str,current:&str)->Result<(Request,Manifest),String>{
    let req:Request=serde_json::from_slice(&read_limited(reader,16384)?).map_err(|e|e.to_string())?;
    let m=verify_manifest(&req.evidence,key,current)?;Ok((req,m))
}
fn verify_staged(stage:&Path)->Result<(Request,Manifest),String>{
    no_links(stage)?;no_links(&stage.join("request.json"))?;no_links(&stage.join("payload.exe"))?;
    let (req,m)=verify_request(fs::File::open(stage.join("request.json")).map_err(|e|e.to_string())?,TRUSTED_UPDATE_KEY_HEX,env!("CARGO_PKG_VERSION"))?;
    verify_payload(fs::File::open(stage.join("payload.exe")).map_err(|e|e.to_string())?,&m)?;
    Ok((req,m))
}
pub fn prepare(r:&Release,data:&Path,prog:&Arc<InstallProgress>)->Result<PathBuf,String>{
    let manifest=verify_manifest(&r.evidence,TRUSTED_UPDATE_KEY_HEX,env!("CARGO_PKG_VERSION"))?;
    bind_release(&manifest,&r.version,r.size)?;
    if !cfg!(windows){return Err("Автоустановка пока поддерживается только на Windows".into());}
    if !trusted(&r.url)||r.url!=asset_url(&manifest.version,ASSET){return Err("Недоверенный адрес обновления".into());}
    let exe=std::env::current_exe().map_err(|e|e.to_string())?;no_links(&exe)?;
    let stage=exe.parent().ok_or("Нет папки приложения")?.join(".limecraft-update");
    fs::create_dir(&stage).map_err(|e|format!("Не удалось создать staging {}: {e}. Остатки предыдущего обновления проверьте вручную.",stage.display()))?;
    let result=(||{
        let client=client()?;
        prog.total.store(r.size,Ordering::Relaxed);prog.current.store(0,Ordering::Relaxed);*prog.current_file.lock().map_err(|e|e.to_string())?=format!("Обновление {}",r.version);
        let mut response=client.get(&r.url).send().map_err(|e|e.to_string())?.error_for_status().map_err(|e|e.to_string())?;
        let payload=stage.join("payload.exe");let mut file=fs::OpenOptions::new().write(true).create_new(true).open(&payload).map_err(|e|e.to_string())?;let mut b=[0;65536];let mut count=0u64;
        loop{if prog.cancelled.load(Ordering::Relaxed){return Err("Обновление отменено".into());}let n=response.read(&mut b).map_err(|e|e.to_string())?;if n==0{break;}count+=n as u64;if count>r.size{return Err("Размер обновления превышен".into());}file.write_all(&b[..n]).map_err(|e|e.to_string())?;prog.current.store(count,Ordering::Relaxed);}
        file.sync_all().map_err(|e|e.to_string())?;drop(file);
        verify_payload(fs::File::open(&payload).map_err(|e|e.to_string())?,&manifest)?;
        let mut magic=[0u8;2];fs::File::open(&payload).map_err(|e|e.to_string())?.read_exact(&mut magic).map_err(|e|e.to_string())?;if &magic!=b"MZ"{return Err("Payload не является Windows exe".into());}
        fs::copy(&exe,stage.join("helper.exe")).map_err(|e|e.to_string())?;
        let req=Request{target:exe.clone(),old_hash:sha(&exe)?,data:data.to_path_buf(),evidence:r.evidence.clone()};
        fs::write(stage.join("request.json"),serde_json::to_vec(&req).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;Ok(stage.join("helper.exe"))
    })();
    if result.is_err(){let _=fs::remove_dir_all(&stage);}result
}
pub fn launch_helper(helper:&Path)->Result<(),String>{
    let exe=std::env::current_exe().map_err(|e|e.to_string())?;
    let stage=exe.parent().ok_or("Нет папки приложения")?.join(".limecraft-update");
    if helper!=stage.join("helper.exe"){return Err("Неверное расположение helper".into());}
    no_links(helper)?;let (req,_)=verify_staged(&stage)?;
    if req.target!=exe || sha(&exe)?!=req.old_hash || sha(helper)?!=req.old_hash{return Err("Helper или текущий exe изменён".into());}
    std::process::Command::new(helper).arg("--limecraft-apply-update").spawn().map(|_|()).map_err(|e|e.to_string())
}
/// Executed by a copy of the old launcher after the UI exits. Only touches fixed staging files and the verified target.
pub fn apply_helper()->Result<(),String>{
    let helper=std::env::current_exe().map_err(|e|e.to_string())?;
    let stage=helper.parent().ok_or("Нет staging")?;let app=stage.parent().ok_or("Нет папки приложения")?;
    if helper.file_name().and_then(|s|s.to_str())!=Some("helper.exe") || stage.file_name().and_then(|s|s.to_str())!=Some(".limecraft-update"){return Err("Неверное расположение updater".into());}
    let (req,manifest)=verify_staged(stage)?;
    if req.target.parent()!=Some(app) || req.target==helper || !req.data.is_absolute(){return Err("Неверная цель updater".into());}
    if !req.target.extension().is_some_and(|e|e.eq_ignore_ascii_case("exe")){return Err("Цель не exe".into());}
    no_links(&req.target)?;no_links(&stage.join("payload.exe"))?;no_links(&stage.join("request.json"))?;
    let receipt=app.join("limecraft-install.json");no_links(&receipt)?;
    let receipt_old=if receipt.exists(){
        let old=fs::read(&receipt).map_err(|e|e.to_string())?;
        let value:serde_json::Value=serde_json::from_slice(&old).map_err(|e|e.to_string())?;
        if value.get("product").and_then(|v|v.as_str())!=Some("LimeCraft") || value.get("sha256").and_then(|v|v.as_str())!=Some(&req.old_hash){return Err("Квитанция установки не соответствует текущему exe".into());}
        Some(old)
    }else{None};
    if sha(&req.target)?!=req.old_hash || sha(&helper)?!=req.old_hash{return Err("Файлы изменились после проверки".into());}
    let backup=stage.join("previous.exe");if backup.exists(){return Err("Резервный exe уже существует".into());}
    let mut moved=false;
    for _ in 0..120 {if fs::rename(&req.target,&backup).is_ok(){moved=true;break;}std::thread::sleep(std::time::Duration::from_millis(500));}
    if !moved{return Err("Лаунчер не закрыт или нет доступа к exe".into());}
    // Recheck after the wait, and again at the final path before receipt changes or execution.
    let recheck=(||{no_links(&stage.join("payload.exe"))?;verify_payload(fs::File::open(stage.join("payload.exe")).map_err(|e|e.to_string())?,&manifest)})();
    if let Err(e)=recheck{let rollback=fs::rename(&backup,&req.target);return Err(format!("Проверка перед заменой: {e}; возврат: {rollback:?}"));}
    if let Err(e)=fs::rename(stage.join("payload.exe"),&req.target){let rollback=fs::rename(&backup,&req.target);return Err(format!("Не удалось заменить exe: {e}; возврат: {rollback:?}"));}
    let installed=(||{no_links(&req.target)?;verify_payload(fs::File::open(&req.target).map_err(|e|e.to_string())?,&manifest)})();
    if let Err(e)=installed{
        let remove=fs::rename(&req.target,stage.join("payload.exe"));
        let restore=if remove.is_ok(){fs::rename(&backup,&req.target)}else{Err(std::io::Error::other("Новый exe не перемещён"))};
        return Err(format!("Проверка после замены: {e}; возврат exe: {restore:?}"));
    }
    // Keep the installer receipt in sync; don't change its data pointer.
    if let Some(old)=receipt_old {
        let update_receipt=(||{
            fs::write(stage.join("previous-receipt.json"),&old).map_err(|e|e.to_string())?;
            let mut value:serde_json::Value=serde_json::from_slice(&old).map_err(|e|e.to_string())?;
            value["sha256"]=manifest.sha256.clone().into();let tmp=app.join(".limecraft-receipt-update.tmp");
            let mut file=fs::OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e|e.to_string())?;
            file.write_all(&serde_json::to_vec_pretty(&value).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;file.sync_all().map_err(|e|e.to_string())?;drop(file);
            fs::rename(tmp,&receipt).map_err(|e|e.to_string())?;Ok::<_,String>(())
        })();
        if let Err(e)=update_receipt {
            let remove=fs::rename(&req.target,stage.join("payload.exe"));
            let restore=if remove.is_ok(){fs::rename(&backup,&req.target)}else{Err(std::io::Error::other("Новый exe не перемещён"))};
            return Err(format!("Квитанция не обновлена: {e}; возврат exe: {restore:?}"));
        }
    }
    fs::write(stage.join("complete"),b"ok").map_err(|e|e.to_string())?;
    std::process::Command::new(&req.target).env("LIMECRAFT_HOME",&req.data).spawn().map_err(|e|e.to_string())?;Ok(())
}
pub fn cleanup_completed(){
    let Ok(exe)=std::env::current_exe()else{return;};let Some(parent)=exe.parent()else{return;};let stage=parent.join(".limecraft-update");
    if !stage.join("complete").is_file(){return;}
    // Helper may still be running; retry cleanup on the next launch rather than deleting unrelated files.
    if no_links(&stage).is_err(){return;}
    for name in ["helper.exe","previous.exe","payload.exe","request.json","previous-receipt.json"]{let _=fs::remove_file(stage.join(name));}
    if !stage.join("helper.exe").exists(){let _=fs::remove_file(stage.join("complete"));let _=fs::remove_dir(stage);}
}
#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    // Public RFC 8032 test vector. Never use this key for releases.
    fn fixture() -> (SigningKey, String, Manifest, Vec<u8>) {
        let seed: [u8; 32] = hex::decode("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60").unwrap().try_into().unwrap();
        let key = SigningKey::from_bytes(&seed);
        let public = hex::encode(key.verifying_key().as_bytes());
        let payload = b"MZtest update".to_vec();
        let m = Manifest {schema:"limecraft-update-v1".into(),version:"v2.0.0".into(),artifact:ASSET.into(),size:payload.len() as u64,sha256:hex::encode(Sha256::digest(&payload))};
        (key, public, m, payload)
    }
    fn signed(key:&SigningKey,m:&Manifest)->SignedManifest {
        let manifest=serde_json::to_string(m).unwrap();
        let signature=hex::encode(key.sign(manifest.as_bytes()).to_bytes());
        SignedManifest{manifest,signature}
    }
    #[test]
    fn valid_signature_and_payload() {
        let (key,public,m,payload)=fixture();
        let verified=verify_manifest(&signed(&key,&m),&public,"1.1.4").unwrap();
        bind_release(&verified,"v2.0.0",payload.len() as u64).unwrap();
        verify_payload(payload.as_slice(),&verified).unwrap();
        assert!(bind_release(&verified,"v2.0.1",verified.size).is_err());
        assert!(bind_release(&verified,"v2.0.0",verified.size+1).is_err());
    }
    #[test]
    fn signature_binds_every_field_and_exact_bytes() {
        let (key,public,m,_)=fixture();
        let original=signed(&key,&m);
        for (field,value) in [("version",serde_json::json!("v3.0.0")),("size",serde_json::json!(m.size+1)),("sha256",serde_json::json!("0".repeat(64))),("artifact",serde_json::json!("other.exe")),("schema",serde_json::json!("other"))] {
            let mut value_json=serde_json::to_value(&m).unwrap();value_json[field]=value;
            let changed=SignedManifest{manifest:serde_json::to_string(&value_json).unwrap(),signature:original.signature.clone()};
            assert!(verify_manifest(&changed,&public,"1.1.4").is_err(),"{field}");
        }
        let mut changed=original.clone();changed.manifest.push('\n');
        assert!(verify_manifest(&changed,&public,"1.1.4").is_err());
        let mut forged=original.clone();forged.signature="00".repeat(64);
        assert!(verify_manifest(&forged,&public,"1.1.4").is_err());
        assert!(verify_manifest(&original,&"00".repeat(32),"1.1.4").is_err());
    }
    #[test]
    fn fail_closed_and_reject_replays_or_invalid_metadata() {
        let (key,public,mut m,_)=fixture();
        let evidence=signed(&key,&m);
        for bad_key in ["","00","not hex"] {assert!(verify_manifest(&evidence,bad_key,"1.1.4").is_err());}
        for current in ["2.0.0","3.0.0"] {assert!(verify_manifest(&evidence,&public,current).is_err());}
        for v in ["v1.1.4","v1.0.0","v2.0.0-beta","vv2.0.0","v02.0.0"] {
            m.version=v.into();assert!(verify_manifest(&signed(&key,&m),&public,"1.1.4").is_err());
        }
        m.version="v2.0.0".into();
        m.size=MAX_PAYLOAD+1;assert!(verify_manifest(&signed(&key,&m),&public,"1.1.4").is_err());
        m.size=0;assert!(verify_manifest(&signed(&key,&m),&public,"1.1.4").is_err());
        assert!(read_limited(&b"oversized"[..],3).is_err());
    }
    #[test]
    fn staging_requires_signed_evidence_not_replaceable_hash() {
        let (key,public,m,payload)=fixture();
        let req=Request{target:PathBuf::from("launcher.exe"),old_hash:"old".into(),data:PathBuf::from("data"),evidence:signed(&key,&m)};
        let bytes=serde_json::to_vec(&req).unwrap();
        let (_,verified)=verify_request(bytes.as_slice(),&public,"1.1.4").unwrap();
        verify_payload(payload.as_slice(),&verified).unwrap();
        let mut changed=payload.clone();changed[2]^=1;
        assert!(verify_payload(changed.as_slice(),&verified).is_err());
        assert!(verify_payload(&payload[..payload.len()-1],&verified).is_err());
        changed=payload.clone();changed.push(0);assert!(verify_payload(changed.as_slice(),&verified).is_err());
        let mut json=serde_json::to_value(&req).unwrap();json["new_hash"]=hex::encode(Sha256::digest(&changed)).into();
        assert!(verify_request(serde_json::to_vec(&json).unwrap().as_slice(),&public,"1.1.4").is_err());
        json.as_object_mut().unwrap().remove("evidence");json.as_object_mut().unwrap().remove("new_hash");
        assert!(verify_request(serde_json::to_vec(&json).unwrap().as_slice(),&public,"1.1.4").is_err());
    }
    #[test]
    fn versions_and_urls() {
        assert!(version("v1.1.4")>version("v1.1.0"));assert!(version("v1.1.4-beta").is_none());
        assert!(!trusted("https://evil.test/releases/download/a"));assert!(trusted(&asset_url("v1.1.4",ASSET)));
    }
}
