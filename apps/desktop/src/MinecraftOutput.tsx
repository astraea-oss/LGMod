import {useEffect,useLayoutEffect,useRef,useState} from 'react';
import {followMinecraftLog,sessionResult,type MinecraftLog} from './minecraft-launch.ts';
import type {DesktopTransport,GameId,MinecraftSession} from './transport.ts';

type Report={name:string;text:string;path:string;shortened:boolean};

/** What the last session printed and how it ended. `logged` is false for games
 * another launcher starts, whose output LGMod never sees. */
export function MinecraftOutput({gameId,session,active,logged,transport}:{gameId:GameId;session:MinecraftSession;active:boolean;logged:boolean;transport:DesktopTransport}) {
  const [log,setLog]=useState<MinecraftLog|null>(null),[error,setError]=useState('');
  const [report,setReport]=useState<Report|null>(null),[copied,setCopied]=useState('');
  const view=useRef<HTMLPreElement>(null),atEnd=useRef(true);
  const reports=session.crashReports||[];
  useEffect(()=>{
    if(!logged)return;
    let stopped=false;
    void (async()=>{
      let current:MinecraftLog|null=null;
      // Once more after the end, for the last lines.
      do{
        try{const next=await followMinecraftLog(transport,gameId,session.id,current);if(stopped)return;current=next;setLog(next);setError('');}
        catch(failure){if(stopped)return;setError(String(failure));}
        if(active)await transport.sleep(1000);
      }while(active&&!stopped);
    })();
    return()=>{stopped=true;};
  },[active,gameId,logged,session.id,transport]);
  // Follows new lines until the reader scrolls up.
  useLayoutEffect(()=>{const element=view.current;if(element&&atEnd.current)element.scrollTop=element.scrollHeight;},[log]);
  const open=async(name:string)=>{setError('');try{setReport({name,...await transport.invoke('minecraft_crash_report',{gameId,sessionId:session.id,name})});}catch(failure){setError(String(failure));}};
  const copy=async(label:string,text:string)=>{try{await transport.clipboard.writeText(text);setCopied(label);}catch(failure){setError(String(failure));}};
  return <>
    <dl className="mc-facts"><div><dt>State</dt><dd>{session.state.replaceAll('_',' ')}</dd></div><div><dt>Result</dt><dd>{sessionResult(session)}</dd></div><div><dt>Mods visible to game</dt><dd>{session.visibilityConfirmed?'Verified':'Not confirmed'}</dd></div><div><dt>Java process</dt><dd>{session.game?.pid||'Not registered'}</dd></div><div><dt>Session</dt><dd>{session.id}</dd></div><div><dt>Detail</dt><dd>{session.detail||'Pending'}</dd></div></dl>
    {error&&<div className="mc-error" role="alert"><span>{error}</span></div>}
    {!!reports.length&&<div className="mc-warning mc-crash" role="status"><strong>{reports.length===1?'The game left a crash report':`The game left ${reports.length} crash reports`}</strong>{reports.map(name=><button className="button small" key={name} aria-expanded={report?.name===name} onClick={()=>report?.name===name?setReport(null):void open(name)}>{name}</button>)}</div>}
    {report&&<section className="mc-log" aria-label="Crash report"><header><strong>Crash report</strong><code>{report.path}</code><button className="button small" onClick={()=>void copy('report',report.text)}>{copied==='report'?'Copied':'Copy'}</button><button className="button small ghost" onClick={()=>setReport(null)}>Close</button></header><pre tabIndex={0}>{report.text}</pre>{report.shortened&&<small className="muted">Only the beginning is shown. Open the file to read the rest.</small>}</section>}
    {logged?<section className="mc-log" aria-label="Game log"><header><strong>Game log</strong>{log?.earlier&&<small className="muted">Older lines are not shown</small>}<span className="spacer"/><button className="button small" disabled={!log?.text} onClick={()=>void copy('log',log?.text||'')}>{copied==='log'?'Copied':'Copy'}</button></header><pre ref={view} tabIndex={0} onScroll={event=>{const {scrollTop,clientHeight,scrollHeight}=event.currentTarget;atEnd.current=scrollHeight-scrollTop-clientHeight<24;}}>{log?.text||(active?'Waiting for the game…':'The game printed nothing.')}</pre></section>:<p className="muted">The launcher that starts this instance keeps its game log.</p>}
  </>;
}
