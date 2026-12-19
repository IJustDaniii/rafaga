// node cdp.mjs <puerto> <filtro> eval "<js>" | shot <png> [w h dark|light]
import fs from "node:fs";
const [,,port,filter,cmd,...a]=process.argv;
const t=(await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find(x=>(x.type+" "+x.url+" "+x.title).includes(filter)&&x.webSocketDebuggerUrl);
if(!t){console.log("sin objetivo",await (await fetch(`http://127.0.0.1:${port}/json`)).text());process.exit(1)}
const ws=new WebSocket(t.webSocketDebuggerUrl);await new Promise(r=>ws.onopen=r);let n=0;const w={};
ws.onmessage=m=>{const d=JSON.parse(m.data);w[d.id]?.(d)};
const s=(method,params={})=>new Promise(r=>{w[++n]=r;ws.send(JSON.stringify({id:n,method,params}))});
if(cmd==="eval"){const r=await s("Runtime.evaluate",{expression:a[0],awaitPromise:true,returnByValue:true,userGesture:true});console.log(r.result.exceptionDetails?JSON.stringify(r.result.exceptionDetails.exception?.description):typeof r.result.result.value==="string"?r.result.result.value:JSON.stringify(r.result.result.value))}
else{if(a[1])await s("Emulation.setDeviceMetricsOverride",{width:+a[1],height:+a[2],deviceScaleFactor:1,mobile:false});if(a[3])await s("Emulation.setEmulatedMedia",{features:[{name:"prefers-color-scheme",value:a[3]}]});await new Promise(r=>setTimeout(r,400));const r=await s("Page.captureScreenshot",{format:"png"});fs.writeFileSync(a[0],Buffer.from(r.result.data,"base64"))}
ws.close();
