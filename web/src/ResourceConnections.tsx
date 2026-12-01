import { useEffect, useState } from 'react';
import { api } from './api';
import type { Resource } from './types';
type Connection={scrape_error?:string|null;key:string;resource:Resource;data_status:string;scrape_status:string;last_observation:number|null;measured_signals:number;mapping_count:number};
type Readiness={prometheus:string;dynamic_discovery:boolean;report_interval_seconds:number;pending_analysis:boolean;resources:Connection[]};
const labels:Record<string,string>={up:'Scraping',down:'Scrape failed',external:'Existing monitoring',not_discovered:'Not discovered',unavailable:'Connection unavailable',unverified:'Unverified',demo:'Demo data',awaiting_report:'Awaiting analysis',no_data:'No measurements',stale:'Stale report data',receiving:'Receiving data'};
function nextStep(row:Connection) {
  if(row.data_status==='demo')return 'Synthetic report';
  if(row.scrape_status==='down')return row.scrape_error || 'Check collector service and network access from Prometheus.';
  if(row.scrape_status==='not_discovered')return 'Check the opt-in tag, discovery configuration and collector installation.';
  if(row.scrape_status==='unavailable')return 'Check the Prometheus connection.';
  if(row.data_status==='awaiting_report')return 'Analysis is pending.';
  if(row.mapping_count===0 && ['EC2','EKS','ECS'].includes(row.resource.service))return 'Add metric mappings for this service.';
  if(row.data_status==='no_data')return 'Check metric mappings and collector identity labels; managed services also need enabled AWS metrics.';
  if(row.data_status==='stale')return 'Run analysis to refresh report data.';
  return `${row.measured_signals} measured signals`;
}
export default function ResourceConnections({revision,onCollector}:{revision:number;onCollector:(resource:Resource)=>void}) {
  const [state,setState]=useState<Readiness|null>(null),[error,setError]=useState(''),[query,setQuery]=useState(''),[page,setPage]=useState(0);
  useEffect(()=>{
    let active=true,busy=false;const controller=new AbortController();
    async function refresh(){if(busy)return;busy=true;try{const next=await api<Readiness>('/onboarding/status',{signal:controller.signal});if(active){setState(next);setError('');}}catch(e){if(active)setError(e instanceof Error?e.message:'Connection status unavailable');}finally{busy=false;}}
    void refresh();const timer=setInterval(()=>{if(document.visibilityState==='visible')void refresh();},15000);
    return()=>{active=false;controller.abort();clearInterval(timer);};
  },[revision]);
  if(!state)return <p role={error?'alert':'status'}>{error||'Checking connections…'}</p>;
  const reportInterval=state.report_interval_seconds%3600===0?`${state.report_interval_seconds/3600} hours`:`${Math.round(state.report_interval_seconds/60)} minutes`;
  const filtered=state.resources.filter(({resource:r})=>`${r.name} ${r.id} ${r.region} ${r.service}`.toLowerCase().includes(query.toLowerCase()));
  const current=Math.min(page,Math.max(0,Math.ceil(filtered.length/20)-1));
  return <section className="resource-connections" aria-label="Resource connections"><dl className="connection-summary"><div><dt>Prometheus</dt><dd>{state.prometheus==='connected'?'Connected':state.prometheus==='unverified'?'Unverified':'Unavailable'}</dd></div><div><dt>Automatic discovery</dt><dd>{state.dynamic_discovery?'Configured':'Not configured'}</dd></div><div><dt>Report frequency</dt><dd>Every {reportInterval}{state.pending_analysis?' · Pending':''}</dd></div></dl>
    {error?<p role="alert">{error}</p>:null}
    <div className="connections-toolbar"><span className="muted">{filtered.length} {filtered.length===1?'resource':'resources'}</span><label className="search"><input type="search" aria-label="Search resources" placeholder="Search resources" value={query} onChange={e=>{setQuery(e.target.value);setPage(0);}}/></label></div>
    <div className="table-wrap"><table aria-label="Resource connections"><thead><tr><th>Resource</th><th>Collection</th><th>Report data</th><th>Next step</th><th>Setup</th></tr></thead><tbody>{filtered.slice(current*20,(current+1)*20).map(row=><tr key={row.key}><td><strong>{row.resource.name}</strong><small>{row.resource.service} · {row.resource.region}</small><code>{row.resource.id}</code></td><td>{labels[row.scrape_status]}</td><td>{labels[row.data_status]}{row.last_observation?<small>{new Date(row.last_observation*1000).toLocaleString()}</small>:null}</td><td>{nextStep(row)}</td><td>{['EC2','EKS','ECS'].includes(row.resource.service)?<button type="button" className="text-button" onClick={()=>onCollector(row.resource)}>Node setup</button>:null}</td></tr>)}</tbody></table></div>
    {!filtered.length?<p>No matching resources.</p>:null}
    {filtered.length>20?<div className="connection-pagination"><button type="button" className="secondary" disabled={current===0} onClick={()=>setPage(current-1)}>Previous</button><span>{current+1} / {Math.ceil(filtered.length/20)}</span><button type="button" className="secondary" disabled={(current+1)*20>=filtered.length} onClick={()=>setPage(current+1)}>Next</button></div>:null}
  </section>;
}
