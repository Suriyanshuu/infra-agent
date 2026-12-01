import { useEffect, useState } from 'react';
import { api } from './api';
import type { LiveMeasurements, Point, Resource } from './types';

const name=(value:string)=>value.replaceAll('_',' ').replace(/^./,c=>c.toUpperCase()).replace(/\bcpu\b/gi,'CPU').replace(/\bio\b/gi,'I/O');
const time=(value:number)=>new Date(value*1000).toLocaleTimeString(undefined,{hour:'2-digit',minute:'2-digit',second:'2-digit'});
function value(number:number|null,unit:string) {
  if(number===null)return 'Unavailable';
  if(unit==='ratio')return `${(number*100).toFixed(1)}%`;
  return `${number.toLocaleString(undefined,{maximumFractionDigits:2})}${unit==='count'?'':` ${unit}`}`;
}
function Timeline({points,unit,signal,end}:{points:Point[];unit:string;signal:string;end:number}) {
  const upper=unit==='ratio'?1:Math.max(...points.map(p=>p.value),1)*1.1;
  const x=(timestamp:number)=>48+(timestamp-(end-900))/900*562;
  const y=(measurement:number)=>150-measurement/upper*125;
  const path=points.map((p,i)=>`${i&&p.timestamp-points[i-1].timestamp<=45?'L':'M'}${x(p.timestamp).toFixed(2)},${y(p.value).toFixed(2)}`).join(' ');
  return <div className="chart"><div className="chart-plot" tabIndex={0} role="region" aria-label="Current measurements chart; scroll horizontally to inspect the timeline"><svg viewBox="0 0 640 190" role="img" aria-label={`${name(signal)} during the last 15 minutes. Collection gaps are left empty.`}>
    {[0,.5,1].map(f=><g key={f}><line x1="48" x2="610" y1={y(upper*f)} y2={y(upper*f)} className="grid-line"/><text x="40" y={y(upper*f)+4} textAnchor="end">{value(upper*f,unit)}</text></g>)}
    <path d={path} className="series-line"/>{points.map(p=><circle key={p.timestamp} cx={x(p.timestamp)} cy={y(p.value)} r="2" className="live-point"/>)}
    <text x="48" y="176">{time(end-900)}</text><text x="610" y="176" textAnchor="end">{time(end)}</text>
  </svg></div></div>;
}

export default function LiveMetrics({resource}:{resource:Resource}) {
  const key=`${resource.account}:${resource.region}:${resource.service}:${resource.id}`;
  const [response,setResponse]=useState<LiveMeasurements|null>(null);
  const [error,setError]=useState('');
  const [signal,setSignal]=useState('cpu_utilization');
  useEffect(()=>{
    let active=true,busy=false;let controller:AbortController|undefined;
    async function refresh() {
      if(busy||document.visibilityState!=='visible')return;
      busy=true;controller=new AbortController();
      const abort=controller;
      const deadline=setTimeout(()=>abort.abort(),14000);
      try {
        const next=await api<LiveMeasurements>(`/resources/${encodeURIComponent(key)}/live`,{signal:abort.signal});
        if(next.resource_key!==key)throw new Error('Measurements did not match the selected resource.');
        if(active){setResponse(next);setError('');}
      } catch(e) {if(active)setError(e instanceof Error&&e.name!=='AbortError'?e.message:'Current measurements could not be refreshed.');}
      finally {clearTimeout(deadline);busy=false;}
    }
    setError('');void refresh();
    const timer=setInterval(()=>void refresh(),15000);
    document.addEventListener('visibilitychange',refresh);
    return()=>{active=false;clearInterval(timer);controller?.abort();document.removeEventListener('visibilitychange',refresh);};
  },[key]);
  const data=response?.resource_key===key?response:null;
  const elapsed=data?.last_sample==null?Infinity:Date.now()/1000-data.last_sample;
  const source=error?'unavailable':data?.source_status==='receiving'&&elapsed>data.stale_after_seconds?'stale':data?.source_status;
  const receiving=source==='receiving';
  const selected=data?.metrics.find(m=>m.signal===signal)??data?.metrics[0];
  const states:Record<string,string>={receiving:'Receiving',disconnected:'Disconnected',stale:'Stale measurements',unverified:'Freshness unverified',unavailable:'Monitoring unavailable',demo:'Demo data'};
  return <section className="live-metrics" aria-label="Current measurements"><div className="section-heading"><h3>Current measurements</h3><span className={`badge ${receiving?'supported':'info'}`}>{source?states[source]??source:'Connecting'}</span></div>
    {error?<p className="error" role="alert">{error}{data?' Previously received measurements remain below.':''}</p>:null}
    {!data?<p role="status">{error?'Current measurements are unavailable.':'Connecting to current measurements…'}</p>:<>
      {source==='disconnected'||source==='stale'||source==='unavailable'?<p className="live-notice">Collection is interrupted. Any values below are last received measurements.</p>:null}
      <div className="live-context"><span>{data.last_sample===null?'Collector sample time unavailable':`Last collector sample ${time(data.last_sample)}`}</span><span>Refreshes every 15 seconds</span></div>
      {data.metrics.length?<><dl className="live-values">{data.metrics.map(metric=><div key={metric.signal}><dt>{name(metric.signal)}</dt><dd>{value(metric.value,metric.unit)}</dd><small>{metric.status==='no_data'?'No recent sample':metric.status==='unavailable'?'Query unavailable':receiving&&metric.status==='current'?'Current':'Freshness not verified'}</small></div>)}</dl>
      {selected?<><label className="live-signal">Recent signal<select value={selected.signal} onChange={e=>setSignal(e.target.value)}>{data.metrics.map(metric=><option key={metric.signal} value={metric.signal}>{name(metric.signal)}</option>)}</select></label>{selected.points.length?<Timeline points={selected.points} unit={selected.unit} signal={selected.signal} end={data.checked_at}/>:<p>No recent measurements for this signal.</p>}{selected.error?<p role="status">{selected.error}</p>:null}</>:null}</>:<p>No current metric mappings are available for this resource.</p>}
      <details className="source-details"><summary>Current measurement source</summary>{data.notes.map(note=><p key={note}>{note}</p>)}{selected?<pre>{selected.query}</pre>:null}</details>
    </>}
  </section>;
}
