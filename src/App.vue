<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch, nextTick } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { version as appVersion } from '../package.json'
import { listen } from '@tauri-apps/api/event'
import { open } from '@tauri-apps/plugin-dialog'
import { readText,writeText } from '@tauri-apps/plugin-clipboard-manager'
import type { Config,HistoryEntry,Job,Phase,Route,Snapshot,Ticket } from './types'

const snap=ref<Snapshot|null>(null)
const page=ref<'tasks'|'new'|'history'|'settings'>('new')
const settingTab=ref<'api'|'download'|'about'>('api')
const draft=ref<Config|null>(null)
const ffmpeg=ref(false)
const toast=ref('');let toastTimer:ReturnType<typeof setTimeout>|undefined
const error=ref('')
const showToast=(message:unknown)=>{toast.value=String(message);clearTimeout(toastTimer);toastTimer=setTimeout(()=>toast.value='',3800)}
const pretty=(e:unknown)=>String(e instanceof Error?e.message:e)
async function run<T>(cmd:string,args:Record<string,unknown>={}):Promise<T|undefined>{
  try{const result=await invoke<T>(cmd,args);await refresh();return result}catch(e){showToast(pretty(e))}
}
let initial=true;let refreshing=false
async function refresh(){
  if(refreshing)return;refreshing=true
  try{
    const next=await invoke<Snapshot>('snapshot')
    snap.value=next
    if(initial){initial=false;page.value=next.jobs.length?'tasks':'new';saveDir.value=next.config.downloader.saveDir;draft.value=JSON.parse(JSON.stringify(next.config));void checkTools()}
    error.value=''
  }catch(e){error.value=pretty(e)}finally{refreshing=false}
}
async function checkTools(){if(snap.value)try{ffmpeg.value=await invoke<boolean>('ffmpeg_ready',{path:snap.value.config.downloader.ffmpegPath})}catch{ffmpeg.value=false}}
const nav=[{key:'tasks',icon:'▤',label:'下载队列'},{key:'new',icon:'＋',label:'新建任务'},{key:'history',icon:'◷',label:'历史记录'},{key:'settings',icon:'⚙',label:'设置'}] as const
function navigate(to:typeof page.value){
  if(to==='settings'&&snap.value&&page.value==='settings')return
  if(to==='settings'&&snap.value)draft.value=JSON.parse(JSON.stringify(snap.value.config))
  page.value=to
  if(to==='new')void nextTick(()=>document.querySelector<HTMLTextAreaElement>('#link')?.focus())
}
const jobs=computed(()=>snap.value?.jobs??[])
const active=computed(()=>jobs.value.filter(j=>j.state==='active'))
const waiting=computed(()=>jobs.value.filter(j=>j.state==='waiting'))
const pending=computed(()=>jobs.value.filter(j=>['active','waiting','held'].includes(j.state)))
const totalSpeed=computed(()=>active.value.reduce((n,j)=>n+j.progress.speed,0))
const filter=ref('all')
const group=(j:Job)=>j.state==='done'?'done':['active','waiting','held'].includes(j.state)?'running':'failed'
const filters=[{key:'all',label:'全部'},{key:'running',label:'进行中'},{key:'done',label:'已完成'},{key:'failed',label:'异常'}]
const list=computed(()=>jobs.value.filter(j=>filter.value==='all'||group(j)===filter.value).slice().sort((a,b)=>rank(a.state)-rank(b.state)))
const taskScroll=ref<HTMLElement|null>(null);const scrollOffset=ref(0);const listHeight=ref(500);const rowHeight=79;
const visibleStart=computed(()=>Math.max(0,Math.floor(scrollOffset.value/rowHeight)-6));
const visibleEnd=computed(()=>Math.min(list.value.length,visibleStart.value+Math.ceil(listHeight.value/rowHeight)+12));
const visibleJobs=computed(()=>list.value.slice(visibleStart.value,visibleEnd.value));
function scrolled(e:Event){const el=e.target as HTMLElement;scrollOffset.value=el.scrollTop;listHeight.value=el.clientHeight}
watch([filter,page],()=>{scrollOffset.value=0;if(taskScroll.value)taskScroll.value.scrollTop=0;void nextTick(()=>{if(taskScroll.value)listHeight.value=taskScroll.value.clientHeight})});
function rank(s:Phase){return ({active:0,waiting:1,held:2,failed:3,cancelled:3,done:4})[s]}
function status(s:Phase){return ({active:'下载中',waiting:'排队中',held:'已暂停',done:'已完成',failed:'下载失败',cancelled:'已取消'})[s]}
function size(n:number){const units=['B','KB','MB','GB','TB'];let i=0;while(n>=1024&&i<4){n/=1024;i++}return n.toFixed(i?1:0)+' '+units[i]}
function seconds(n:number){const s=Math.floor(n);return [Math.floor(s/3600),Math.floor(s/60)%60,s%60].map(x=>String(x).padStart(2,'0')).join(':')}
function waitPosition(j:Job){return waiting.value.findIndex(k=>k.ticket.id===j.ticket.id)+1}
function jobStage(j:Job){if(j.stopping)return '正在取消';if(j.state==='waiting'&&j.progress.parts)return '等待续传';if(j.state==='active')return j.progress.idleSeconds>=12&&j.progress.stage==='下载中'?'等待分片 '+j.progress.idleSeconds+' 秒':j.progress.stage||'准备中';return j.state==='waiting'&&waitPosition(j)===1?'下一位':status(j.state)}
function jobRate(j:Job){if(j.state==='waiting')return '第 '+waitPosition(j)+' 位';if(j.state==='active'){if(j.progress.stage==='合并中')return 'FFmpeg';if(j.progress.speed>0)return size(j.progress.speed)+'/s';return '等待数据'}return j.ticket.time?.slice(11,16)||''}
function primaryLabel(j:Job){return ({active:'取消',waiting:waitPosition(j)>1?'置顶':'暂停',held:'继续',done:'目录',failed:'重试',cancelled:'重试'})[j.state]}
async function primary(j:Job){if(j.state==='active')await task('cancel',j);else if(j.state==='waiting')waitPosition(j)>1?await task('reorder',j,{movement:-99999}):await task('hold',j);else if(j.state==='held')await task('hold',j);else if(j.state==='done')await openPath(j.ticket.saveDir);else await task('retry',j)}
async function task(cmd:string,j:Job,args:Record<string,unknown>={}){menu.value=null
  if(cmd==='cancel'||(cmd==='remove'&&j.state==='failed')){
    const action=cmd==='cancel'?'取消任务':'移除任务'
    if(!await confirmBox(action,j.ticket.fileName+' 已完成 '+j.progress.parts+' 片。'+action+'会删除此任务的分片缓存。',action+'并删除缓存'))return
  }
  await run(cmd,{id:j.ticket.id,...args})}
async function setLimit(n:number){if(n>=1&&n<=5)await run('set_concurrent',{n})}
const speedSamples=ref<number[]>([])
const chart=computed(()=>{const a=speedSamples.value,max=Math.max(1,...a);return a.map((n,i)=>(i*3)+','+(30-26*n/max)).join(' ')})
watch(totalSpeed,x=>{speedSamples.value=[...speedSamples.value.slice(-48),x]})

const link=ref(''),fileName=ref(''),saveDir=ref(''),routes=ref<Route[]>([]),selected=ref(-1),batch=ref(false)
const parsing=ref(false),parseStatus=ref('支持批量直链，每行一个。Enter 解析，Shift + Enter 换行。'),parseBad=ref(false)
let parseGeneration=0;let parsedSource=''
const submitting=ref(false)
function links(){return [...new Set(link.value.split(/[\r\n]+/).map(s=>s.trim()).filter(Boolean))]}
function validURL(s:string){try{const u=new URL(s);return ['http:','https:'].includes(u.protocol)&&!!u.hostname&&!/[\u0000-\u001F"]/.test(s)}catch{return false}}
function isHls(s:string){return validURL(s)&&new URL(s).pathname.toLowerCase().endsWith('.m3u8')}
function bind(values:Route[],many:boolean){routes.value=values;selected.value=0;batch.value=many;parsedSource=link.value.trim();parseBad.value=false;parseStatus.value=many?'已识别 '+values.length+' 条直链，将全部加入队列':'已找到 '+values.length+' 条线路，选择一条后加入队列'}
watch(link,()=>{parseGeneration++;routes.value=[];selected.value=-1;parsedSource='';if(parsing.value)void invoke('cancel_parse').catch(()=>{});parseStatus.value='支持批量直链，每行一个。Enter 解析，Shift + Enter 换行。';parseBad.value=false})
function parseMessage(s:string,bad=true){parseStatus.value=s;parseBad.value=bad}
function direct(force=false){const values=links();if(!values.length||values.some(s=>!validURL(s))){if(force)parseMessage('请输入有效的 HTTP 或 HTTPS 地址');return false}if(!force&&values.some(s=>!isHls(s)))return false;bind(values.map((url,i)=>({url,name:values.length>1?'直链 '+(i+1):'直链',duration:''})),values.length>1);return true}
async function parseInput(){
  if(parsing.value){await invoke('cancel_parse');return}
  if(direct())return
  const values=links();if(!values.length||!values.every(validURL)){parseMessage('请输入有效的 HTTP 或 HTTPS 地址');return}
  if(values.length>1){parseMessage('一次只解析一个页面，批量添加仅支持直链');return}
  if(!snap.value)return
  parsing.value=true;const generation=++parseGeneration;parseMessage('正在请求解析接口…',false)
  try{const result=await invoke<Route[]>('parse_api',{cfg:snap.value.config.api,url:values[0]});if(generation===parseGeneration)bind(result,false)}
  catch(e){if(generation===parseGeneration)parseMessage(pretty(e))}
  finally{parsing.value=false}
}
async function useDirect(){if(parsing.value){await invoke('cancel_parse');parseGeneration++;parsing.value=false}direct(true)}
async function paste(){try{link.value=(await readText()).trim()}catch(e){showToast(pretty(e))}}
async function browse(target:'saveDir'|'defaultDir'|'ffmpeg'){
  try{const path=await open(target==='ffmpeg'?{multiple:false,filters:[{name:'程序',extensions:['exe']}]}:{directory:true,multiple:false})
    if(typeof path==='string'){if(target==='saveDir')saveDir.value=path;else if(draft.value)target==='ffmpeg'?draft.value.downloader.ffmpegPath=path:draft.value.downloader.saveDir=path}
  }catch(e){showToast(pretty(e))}
}
async function submit(){
  if(parsing.value||submitting.value||!snap.value)return
  if(!parsedSource||parsedSource!==link.value.trim()){if(!direct()){await parseInput();return}}
  if(selected.value<0){showToast('请先选择线路');return}
  submitting.value=true
  try{
    const chosen=batch.value?routes.value:[routes.value[selected.value]]
    if(!saveDir.value.trim())throw Error('请选择完整的保存路径')
    const base=await invoke<string>('clean_name',{name:fileName.value})
    const tickets:Ticket[]=[]
    for(let i=0;i<chosen.length;i++){
      const r=chosen[i]
      let n=base||await invoke<string>('suggest_name',{route:batch.value?'视频':r.name})
      if(batch.value)n=n.slice(0,140)+'_'+String(i+1).padStart(3,'0')
      n=await invoke<string>('clean_name',{name:n})
      const replace=await invoke<boolean>('file_exists',{dir:saveDir.value.trim(),name:n})
      if(replace&&!await confirmBox('确认替换',n+'.mp4 已存在。仅在新的下载完整成功后替换旧文件。','替换'))return
      tickets.push({pageUrl:batch.value?r.url:parsedSource,mediaUrl:r.url,lineName:r.name,fileName:n,saveDir:saveDir.value.trim(),replace})
    }
    await invoke('submit',{tickets})
    fileName.value='';filter.value='all';navigate('tasks');await refresh()
    const message='已加入 '+tickets.length+' 个任务'
    showToast(snap.value.paused ? message+'，队列已暂停，点击「启动队列」开始下载' : message)
  }catch(e){showToast(pretty(e))}finally{submitting.value=false}
}
function displayURL(s:string){try{const u=new URL(s);return u.host+u.pathname}catch{return s}}
function edit(t:Ticket){menu.value=null;navigate('new');link.value=t.pageUrl||t.mediaUrl;fileName.value=t.fileName;saveDir.value=t.saveDir}
async function copy(s:string){try{await writeText(s);showToast('已复制')}catch(e){showToast(pretty(e))}}
async function openPath(s:string){await run('open_path',{path:s})}
const search=ref('')
const history=computed(()=> (snap.value?.history??[]).map((item,index)=>({item,index})).filter(({item})=>(item.ticket.fileName+' '+item.ticket.lineName+' '+status(item.status)+' '+item.ticket.saveDir).toLowerCase().includes(search.value.toLowerCase())))
async function clearHistory(){if(await confirmBox('清空历史','清空全部历史记录？本地视频不会删除。','清空'))await run('clear_history')}
const menu=ref<{x:number;y:number;job?:Job;entry?:HistoryEntry;index?:number}|null>(null)
function showMenu(e:MouseEvent,j?:Job,h?:HistoryEntry,index?:number){e.preventDefault();e.stopPropagation();const x=Math.min(e.clientX,window.innerWidth-216);const y=Math.min(e.clientY,window.innerHeight-365);menu.value={x:Math.max(8,x),y:Math.max(8,y),job:j,entry:h,index}}
const menuTicket=computed(()=>menu.value?.job?.ticket??menu.value?.entry?.ticket)
const menuOutput=computed(()=>menu.value?.job?.outputFile??menu.value?.entry?.outputFile??'')
function showProgress(j:Job){return j.state==='active'||(j.progress.parts>0&&['held','waiting','failed'].includes(j.state))}
const diagnostic=ref<string|null>(null)
const diagnosticJob=computed(()=>jobs.value.find(j=>j.ticket.id===diagnostic.value))
const diagnosticText=computed(()=>{const j=diagnosticJob.value;if(!j)return '';return [j.ticket.fileName,jobStage(j)+'   '+jobRate(j),'耗时 '+seconds(j.progress.elapsedSeconds),'分片 '+j.progress.parts+'/'+j.progress.totalParts+'   已完成 '+size(j.progress.bytes),'复用 '+j.progress.reused+' 片    本次下载 '+(j.progress.parts-j.progress.reused)+' 片    损坏 '+j.progress.damaged+' 片','重试 '+j.progress.retries+' 次    超时 '+j.progress.timeouts+' 次',j.error||j.progress.message].filter(Boolean).join('\n')})
const testUrl=ref(''),testResult=ref(''),testing=ref(false),saving=ref(false)
async function testApi(){
  if(!draft.value||testing.value)return
  if(!validURL(testUrl.value)){testResult.value='请输入有效页面链接';return}
  testing.value=true;testResult.value='正在测试…'
  try{const r=await invoke<Route[]>('parse_api',{cfg:draft.value.api,url:testUrl.value});testResult.value='找到 '+r.length+' 条线路 · '+r.slice(0,6).map(x=>x.name).join(' · ')}
  catch(e){testResult.value=pretty(e)}finally{testing.value=false}
}
async function saveConfig(){
  if(!draft.value||saving.value)return
  saving.value=true
  try{await invoke('save_config',{config:draft.value});saveDir.value=draft.value.downloader.saveDir;await refresh();await checkTools();showToast('设置已保存')}
  catch(e){showToast(pretty(e))}finally{saving.value=false}
}

const prompt=ref<{title:string;text:string;yes:string}|null>(null)
let answerPrompt:((value:boolean)=>void)|null=null
function confirmBox(title:string,text:string,yes:string):Promise<boolean>{return new Promise(resolve=>{if(answerPrompt)answerPrompt(false);answerPrompt=resolve;prompt.value={title,text,yes}})}
function decide(value:boolean){const resolve=answerPrompt;answerPrompt=null;prompt.value=null;resolve?.(value)}
const closing=ref(false)
async function onClose(){
  if(closing.value)return
  if(active.value.length&&!await confirmBox('保存并退出','已完成的分片会保留。下次点击「启动队列」时，将校验缓存并继续下载剩余分片。','保存并退出'))return
  closing.value=true
  try{await invoke('quit_confirmed')}catch(e){closing.value=false;showToast(pretty(e))}
}
function onKey(e:KeyboardEvent){
  if(e.ctrlKey&&e.key.toLowerCase()==='n'){e.preventDefault();navigate('new')}
  if(e.ctrlKey&&e.key.toLowerCase()==='f'&&page.value==='history'){e.preventDefault();document.querySelector<HTMLInputElement>('#history-search')?.focus()}
  if(e.key==='Escape'){menu.value=null;diagnostic.value=null;toast.value='';if(prompt.value)decide(false);if(parsing.value)void invoke('cancel_parse')}
}
let poll:ReturnType<typeof setInterval>|undefined;let unlisten:(()=>void)|undefined
onMounted(async()=>{await refresh();poll=setInterval(refresh,600);window.addEventListener('keydown',onKey);try{unlisten=await listen('close-requested',onClose)}catch{}})
onUnmounted(()=>{clearInterval(poll);clearTimeout(toastTimer);window.removeEventListener('keydown',onKey);unlisten?.()})
</script>

<template>
  <div class="shell" @click="menu=null">
    <aside class="sidebar">
      <div class="brand"><div class="brand-mark"><svg viewBox="0 0 32 32" fill="none"><path d="M6 7h10c6 0 9 3.5 9 8 0 3-1.6 5.6-4.6 7L27 27h-7l-8-8h4c2 0 3.6-1.5 3.6-4S18 11 16 11h-5v16H6V7z" fill="currentColor"/><path d="M3 3h26" stroke="currentColor" opacity=".5" stroke-width="2" stroke-linecap="round"/></svg></div><div><strong>Rustream</strong><small>原生视频下载器</small></div></div>
      <div class="nav-group"><button v-for="n in nav.slice(0,3)" :key="n.key" class="nav" :class="{chosen:page===n.key}" @click="navigate(n.key)"><span class="nav-icon">{{n.icon}}</span>{{n.label}}<span v-if="n.key==='tasks'&&pending.length" class="count">{{pending.length}}</span></button></div>
      <div class="sidebar-bottom"><button class="nav" :class="{chosen:page==='settings'}" @click="navigate('settings')"><span class="nav-icon">⚙</span>设置</button><div class="rule"></div><p class="health" :class="{bad:!ffmpeg}"><span class="dot"></span>{{ffmpeg?'FFmpeg 已就绪':'请检查 FFmpeg'}}</p><p class="muted version">Version {{ appVersion }}</p></div>
    </aside>
    <main v-if="snap" class="main">
      <div v-if="snap.warning" class="warning">{{snap.warning}}</div>
      <section v-if="page==='tasks'" class="page">
        <header class="heading"><div><h1>下载队列</h1><p>{{snap.paused?'队列已暂停，点击「启动队列」开始等待中的任务':'管理下载顺序、并发与任务进度'}}</p></div><button class="primary" @click="navigate('new')">＋ 新建任务</button></header>
        <div class="stats"><div><span>总下载速度</span><strong class="mint">{{size(totalSpeed)}}/s</strong><svg class="speed-chart" viewBox="0 0 150 30" preserveAspectRatio="none"><polyline :points="chart" fill="none" stroke="currentColor" stroke-width="1.4"/></svg></div><div><span>正在运行</span><strong>{{active.length}} <small>/ {{snap.config.downloader.maxConcurrent}}</small></strong></div><div><span>等待任务</span><strong>{{waiting.length}}</strong></div></div>
        <div class="toolbar"><div class="filters"><button v-for="f in filters" :key="f.key" :class="{selected:filter===f.key}" @click="filter=f.key">{{f.label}} <small>{{jobs.filter(j=>f.key==='all'||group(j)===f.key).length}}</small></button></div><div class="inline"><span class="muted">并发</span><button class="square" :disabled="snap.config.downloader.maxConcurrent===1" @click="setLimit(snap.config.downloader.maxConcurrent-1)">−</button><strong>{{snap.config.downloader.maxConcurrent}}</strong><button class="square" :disabled="snap.config.downloader.maxConcurrent===5" @click="setLimit(snap.config.downloader.maxConcurrent+1)">+</button><button @click="run('set_paused',{paused:!snap.paused})" :class="{accent:snap.paused}">{{snap.paused?'启动队列':'暂停队列'}}</button></div></div>
        <div class="panel taskpanel">
          <div ref="taskScroll" class="task-scroll" v-if="list.length" @scroll="scrolled"><div :style="{height:visibleStart*rowHeight+'px'}"></div>
            <article v-for="j in visibleJobs" :key="j.ticket.id" class="task-row" :class="j.state" @contextmenu="showMenu($event,j)" @dblclick="j.outputFile&&openPath(j.outputFile)">
              <div class="task-icon">{{j.state==='done'?'✓':j.state==='failed'?'!':j.state==='active'?'↓':j.state==='held'?'Ⅱ':j.state==='cancelled'?'×':'◷'}}</div>
              <div class="task-detail"><div class="task-title"><b :title="j.ticket.fileName">{{j.ticket.fileName}}</b><span v-if="showProgress(j)" class="task-percent">{{j.progress.percent.toFixed(1)}}%</span></div><div v-if="showProgress(j)" class="bar"><i :style="{width:j.progress.percent+'%'}"></i></div><p :title="j.error||j.ticket.saveDir">{{j.error||(showProgress(j)?j.ticket.lineName+' · '+j.progress.parts+'/'+j.progress.totalParts+' 片 · '+size(j.progress.bytes):j.ticket.lineName+' · '+j.ticket.saveDir)}}</p></div>
              <div class="task-status"><span>{{jobStage(j)}}</span><small>{{jobRate(j)}}</small></div><div class="task-actions"><button :disabled="j.stopping" @click="primary(j)">{{primaryLabel(j)}}</button><button class="ghost square" @click="showMenu($event,j)" aria-label="更多操作">⋯</button></div>
            </article><div :style="{height:(list.length-visibleEnd)*rowHeight+'px'}"></div>
          </div>
          <div v-else class="empty"><div class="empty-icon">⇩</div><b>{{filter==='all'?'队列为空':'暂无'+filters.find(f=>f.key===filter)?.label+'任务'}}</b><p>按 Ctrl + N 新建下载任务</p><button class="primary" @click="navigate('new')">新建任务</button></div>
          <footer class="list-footer"><span>右键查看更多操作</span><div><button class="ghost" @click="run('retry_failed')">重试失败</button><button class="ghost" @click="run('clear_done')">清空已完成</button></div></footer>
        </div>
      </section>
      <section v-else-if="page==='new'" class="page">
        <header class="heading"><div><h1>新建任务</h1><p>粘贴视频页面地址，或直接添加 M3U8 链接</p></div><button class="ghost accent" @click="paste">▣ 从剪贴板粘贴</button></header>
        <div class="panel address"><div class="inline"><div class="input-wrap grow"><textarea id="link" v-model="link" placeholder="https://example.com/video.m3u8" @keydown.enter.exact.prevent="parseInput"></textarea><button v-if="link" class="clear" @click="link=''">×</button></div><button class="primary" @click="parseInput">{{parsing?'取消解析':'解析线路'}}</button></div><p class="hint" :class="{bad:parseBad}">{{parseStatus}}</p></div>
        <div class="new-grid">
          <div class="panel routes"><div class="section-title"><b>可用线路</b><button class="ghost accent" @click="useDirect">按直链添加</button></div><div v-if="routes.length" class="route-list"><button v-for="(r,i) in routes" :key="i" class="route" :class="{selected:selected===i||batch}" @click="selected=i" @dblclick="submit"><span class="mint">⛓</span><span class="route-info"><b>{{r.name}}</b><small>{{displayURL(r.url)}}</small></span><small>{{r.duration}}</small></button></div><div v-else class="empty"><span class="empty-icon">⛓</span><p>解析后在这里选择线路</p></div></div>
          <div class="panel form"><h2>保存选项</h2><label>文件名 · 留空自动命名<input v-model="fileName" @keydown.enter.prevent="submit" placeholder="自动生成文件名"/></label><label>保存位置<div class="inline"><input class="grow" v-model="saveDir" placeholder="选择目录"/><button @click="browse('saveDir')">浏览</button></div></label><p class="hint">无需填写后缀，批量任务自动添加序号。</p><div class="rule"></div><div class="section-title"><span class="muted">同时下载</span><div class="inline"><button class="square" :disabled="snap.config.downloader.maxConcurrent===1" @click="setLimit(snap.config.downloader.maxConcurrent-1)">−</button><b>{{snap.config.downloader.maxConcurrent}}</b><button class="square" :disabled="snap.config.downloader.maxConcurrent===5" @click="setLimit(snap.config.downloader.maxConcurrent+1)">+</button></div></div><p class="mint">{{snap.paused?'队列已暂停':active.length+' 个下载中，'+waiting.length+' 个等待'}}</p></div>
        </div>
        <footer class="submit-footer"><button class="ghost" @click="navigate('tasks')">查看下载队列 →</button><button class="primary large" :disabled="submitting||parsing" @click="submit">{{submitting?'正在提交…':'↓ 加入下载队列'}}</button></footer>
      </section>
      <section v-else-if="page==='history'" class="page">
        <header class="heading"><div><h1>历史记录</h1><p>最近 200 条任务，双击打开视频文件</p></div><button @click="clearHistory">清空记录</button></header>
        <div class="inline"><label for="history-search" class="muted">搜索</label><input id="history-search" class="grow" v-model="search" placeholder="文件名、线路、状态或目录"/></div>
        <div class="panel taskpanel">
          <div v-if="history.length" class="task-scroll">
            <article v-for="({item:h,index},i) in history" :key="index+'-'+i" class="history-row" :class="h.status" @dblclick="h.outputFile&&openPath(h.outputFile)" @contextmenu="showMenu($event,undefined,h,index)">
              <div class="task-detail"><b>{{h.ticket.fileName}}</b><p :title="h.ticket.saveDir">{{h.ticket.lineName}} · {{h.ticket.saveDir}}</p></div><span class="muted history-time">{{h.time}}</span><span class="state-label">{{status(h.status)}}</span><div class="task-actions"><button @click="openPath(h.ticket.saveDir)">打开目录</button><button class="ghost square" @click="showMenu($event,undefined,h,index)">⋯</button></div>
            </article>
          </div><div v-else class="empty"><span class="empty-icon">◷</span><p>{{search?'没有找到匹配的记录':'暂无历史记录'}}</p></div>
        </div>
      </section>
      <section v-else-if="page==='settings'&&draft" class="page">
        <header class="heading"><div><h1>设置</h1><p>更改将在保存后应用于新启动的任务</p></div><button class="primary" :disabled="saving" @click="saveConfig">{{saving?'保存中…':'✓ 保存设置'}}</button></header>
        <div class="filters"><button v-for="t in [{k:'api',v:'解析接口'},{k:'download',v:'下载器'},{k:'about',v:'关于'}] as const" :key="t.k" :class="{selected:settingTab===t.k}" @click="settingTab=t.k">{{t.v}}</button></div>
        <div class="settings-scroll">
          <template v-if="settingTab==='api'"><div class="panel form"><h2>请求配置</h2><label>接口地址<input v-model="draft.api.endpoint" placeholder="https://your-api.com/parse"/></label><div class="fields"><label>请求方式<select v-model="draft.api.method"><option>POST_FORM</option><option>POST_JSON</option><option>GET</option></select></label><label>URL 参数名<input v-model="draft.api.urlParam"/></label></div><div class="fields"><label>附加参数 · 每行 key=value<textarea v-model="draft.api.extraParams"/></label><label>请求头 · 每行 Key: Value<textarea v-model="draft.api.headers"/></label></div><label>请求超时（秒）<input type="number" min="1" max="600" v-model.number="draft.api.timeoutSeconds"/></label></div><div class="panel form"><h2>返回字段</h2><div class="fields"><label>线路数组路径<input v-model="draft.api.itemsPath"/></label><label>名称字段<input v-model="draft.api.nameField"/></label></div><div class="fields"><label>地址字段<input v-model="draft.api.urlField"/></label><label>时长字段<input v-model="draft.api.durationField"/></label></div><div class="fields"><label>状态码路径（留空跳过）<input v-model="draft.api.codePath"/></label><label>成功值<input v-model="draft.api.codeValue"/></label></div><label>测试页面链接<div class="inline"><input class="grow" v-model="testUrl" placeholder="测试用合法视频地址"/><button :disabled="testing" @click="testApi">测试解析</button></div></label><p class="mint wrap">{{testResult}}</p></div></template>
          <div v-else-if="settingTab==='download'" class="panel form"><h2>下载引擎与存储</h2><p class="hint">原生 HLS 引擎，无需 N_m3u8DL。FFmpeg 仅用于本地无损封装。</p><label>FFmpeg 程序<div class="inline"><input class="grow" v-model="draft.downloader.ffmpegPath"/><button @click="browse('ffmpeg')">浏览</button></div></label><label>默认保存目录<div class="inline"><input class="grow" v-model="draft.downloader.saveDir"/><button @click="browse('defaultDir')">浏览</button></div></label><div class="fields"><label>分片线程预算（1–128）<input type="number" min="1" max="128" v-model.number="draft.downloader.threads"/></label><label>分片超时（秒）<input type="number" min="1" max="600" v-model.number="draft.downloader.timeout"/></label></div><label>分片失败重试（0–10）<input type="number" min="0" max="10" v-model.number="draft.downloader.retries"/></label><label>媒体请求头 · 每行 Key: Value<textarea v-model="draft.downloader.mediaHeaders" placeholder="Referer: https://example.com/"/></label><p class="hint">解析接口请求头与媒体请求头相互独立。Cookie、Authorization 仅发送给媒体地址的同源请求。</p><label class="check"><input type="checkbox" v-model="draft.downloader.autoOpenFolder"/>下载完成后打开文件夹</label></div>
          <div v-else class="panel about"><div class="brand large-brand"><div class="brand-mark">R</div><div><strong>Rustream {{ appVersion }}</strong><small>原生 Rust HLS 下载器</small></div></div><p>Rust 原生并发下载，FFmpeg 无损封装。仅下载你有权保存的内容。</p><p>支持已结束的 HLS 点播清单、TS / fMP4、普通 AES-128（合法授权密钥），不支持 DRM 或直播录制。</p><p>重启后点击「启动队列」即可续传。已完成的分片通过校验后会自动跳过。</p><p>配置、历史和队列可能包含私密链接和请求头，请妥善保管。</p><p>数据目录：{{snap.dataDir}}</p><button @click="openPath(snap.dataDir)">打开数据目录</button><p class="muted">Ctrl + N 新建任务 · Ctrl + F 搜索历史 · Esc 取消解析</p></div>
        </div>
      </section>
    </main>
    <main v-else class="main empty"><h1>Rustream</h1><p>{{error||'正在读取本地配置…'}}</p><button v-if="error" @click="refresh">重试</button></main>

    <div v-if="menu" class="context-menu" :style="{left:menu.x+'px',top:menu.y+'px'}" @click.stop>
      <template v-if="menu.job"><button @click="diagnostic=menu.job!.ticket.id!;menu=null">任务诊断</button><template v-if="menu.job.state==='waiting'"><button @click="task('reorder',menu.job,{movement:-99999})">置顶</button><button @click="task('reorder',menu.job,{movement:-1})">上移</button><button @click="task('reorder',menu.job,{movement:1})">下移</button></template><button v-if="['waiting','held'].includes(menu.job.state)" @click="task('hold',menu.job)">{{menu.job.state==='held'?'继续等待':'暂停等待'}}</button><button v-if="['active','held','waiting'].includes(menu.job.state)" @click="task('cancel',menu.job)">取消任务</button><button v-if="['failed','cancelled'].includes(menu.job.state)" @click="task('retry',menu.job)">重试下载</button><button v-if="menu.job.error" @click="copy(menu.job.error);menu=null">复制错误信息</button></template>
      <div class="rule"></div><button v-if="menuOutput" @click="openPath(menuOutput);menu=null">打开视频文件</button><button @click="openPath(menuTicket!.saveDir);menu=null">打开所在文件夹</button><button @click="edit(menuTicket!)">重新解析 / 编辑</button><button @click="copy(menuTicket!.mediaUrl);menu=null">复制下载地址</button><button @click="copy(menuTicket!.pageUrl);menu=null">复制页面地址</button><button v-if="menu.job&&!['active','held','waiting'].includes(menu.job.state)" @click="task('remove',menu.job)">从列表移除</button><button v-if="menu.entry" @click="run('remove_history',{index:menu.index});menu=null">移除历史记录</button>
    </div>
    <div v-if="diagnosticJob" class="overlay" @click.self="diagnostic=null"><div class="dialog"><h2>任务诊断</h2><p class="hint">重试和超时为原生引擎实际计数</p><pre>{{diagnosticText}}</pre><div class="dialog-actions"><button @click="copy(diagnosticText)">复制诊断</button><button class="primary" @click="diagnostic=null">关闭</button></div></div></div>
    <div v-if="prompt" class="overlay"><div class="dialog"><h2>{{prompt.title}}</h2><p>{{prompt.text}}</p><div class="dialog-actions"><button @click="decide(false)">返回</button><button class="primary" @click="decide(true)">{{prompt.yes}}</button></div></div></div>
    <div v-if="closing" class="overlay"><div class="dialog"><h2>正在停止下载并保存队列…</h2><p>未完成的任务将在下次启动时恢复。</p></div></div>
    <div v-if="toast" class="toast" role="status" @click="toast=''">{{toast}}</div>
  </div>
</template>
