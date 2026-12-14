// Prebuilt NSH runner: only the signed sibling Rust owner is granted execution.
// IPC contains handles and typed UI projections. File pickers run in the owner.
import {spawn} from "process";
import {Application,Menu} from "nsh/desktop";
import type {Host} from "./src/state/store";
import type {AudioRoute,UiEvent} from "./src/bridge/contracts";

const child=spawn("Softphone",["--service"],{stdin:"pipe",lines:true});
let serial=0,stopped=false;
const pending=new Map<number,{resolve:(value:any)=>void;reject:()=>void}>();
function rpc<T>(method:string,args:unknown=null):Promise<T>{
  return new Promise((resolve,reject)=>{
    if(stopped){reject(new Error("Unavailable"));return}
    const id=++serial;
    pending.set(id,{resolve,reject:()=>reject(new Error("HostRejected"))});
    try{child.write(JSON.stringify({id,method,args})+"\n")}catch{pending.delete(id);reject(new Error("Unavailable"))}
  })
}
function close(){
 stopped=true;
 for(const p of pending.values())p.reject();
 pending.clear();
}
child.on("stdout",line=>{
 try{
  const {id,ok,value}=JSON.parse(line);
  const slot=pending.get(id);pending.delete(id);
  if(ok)slot?.resolve(value);else slot?.reject();
 }catch{close()}
});
child.on("exit",close);
Application.on("quitRequest",async()=>{
 if(stopped||await rpc<boolean>("quit",true).catch(()=>true))Application.quit();
});
export const service:Host={
 dispatch_ui_json:json=>rpc<string>("dispatch_ui_json",json),
 events_since:rev=>rpc<UiEvent[]>("events_since",rev),
 pickSource:method=>rpc<string|null>("pickSource",method),
 saveDiagnostics:json=>rpc<boolean>("saveDiagnostics",json),
 testMicrophone:()=>rpc<boolean>("testMicrophone"),
 openSettings:()=>rpc<void>("openSettings"),
 requestNotifications:()=>rpc<boolean>("requestNotifications"),
 notifyIncoming:(id,title,subtitle,body)=>rpc<boolean>("notifyIncoming",{id,title,subtitle,body}),
 closeIncomingNotification:id=>rpc<void>("closeIncomingNotification",id),
 async chooseOutput(){
  const devices=await rpc<{id:string,label:string}[]>("outputs");
  let selected:AudioRoute|null=null;
  await Menu.popup([{label:"系统默认",onSelect:()=>{selected="Default"}},...devices.map(d=>({label:d.label,onSelect:()=>{selected={DesktopDevice:d.id}}}))]);
  return selected?rpc<AudioRoute|null>("chooseOutput",selected):null;
 },
};
