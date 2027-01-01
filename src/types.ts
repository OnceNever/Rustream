export interface ApiConfig {endpoint:string;method:string;urlParam:string;extraParams:string;headers:string;itemsPath:string;nameField:string;urlField:string;durationField:string;codePath:string;codeValue:string;timeoutSeconds:number}
export interface DownloadConfig {ffmpegPath:string;saveDir:string;maxConcurrent:number;threads:number;timeout:number;retries:number;autoOpenFolder:boolean;mediaHeaders:string}
export interface Config { api:ApiConfig;downloader:DownloadConfig;window:{width:number;height:number;maximized:boolean} }
export type Phase='waiting'|'active'|'held'|'done'|'failed'|'cancelled'
export interface Ticket {id?:string;pageUrl:string;mediaUrl:string;fileName:string;lineName:string;saveDir:string;replace:boolean;time?:string}
export interface Progress {reused:number;damaged:number;stage:string;percent:number;bytes:number;speed:number;parts:number;totalParts:number;retries:number;timeouts:number;elapsedSeconds:number;idleSeconds:number;message:string}
export interface Job {ticket:Ticket;state:Phase;error:string;outputFile:string;progress:Progress;stopping:boolean}
export interface HistoryEntry {ticket:Ticket;time:string;status:Phase;outputFile:string;error:string}
export interface Snapshot {config:Config;jobs:Job[];history:HistoryEntry[];paused:boolean;dataDir:string;warning:string}
export interface Route {name:string;url:string;duration:string}
