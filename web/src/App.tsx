import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import SettingsPage from './SettingsPage';
import ForecastPanel from './ForecastPanel';
import LiveMetrics from './LiveMetrics';
import ThemeToggle from './ThemeToggle';
import { api, finishSignIn, signIn, signOut } from './api';
import type { AuthConfig, Evidence, Finding, Job, Recommendation, Report, ReportSummary, ResourceAnalysis, Status } from './types';

type Page = 'findings'|'resources'|'reports'|'settings';
type Entry = {finding:Finding;analysis:ResourceAnalysis};
const title = (value:string) => value.replaceAll('_',' ').replace(/^./,c=>c.toUpperCase()).replace(/\bcpu\b/gi,'CPU').replace(/\bslo\b/gi,'SLO').replace(/\bio\b/gi,'I/O');
const resourceKey=(resource:ResourceAnalysis['resource'])=>`${resource.account}:${resource.region}:${resource.service}:${resource.id}`;
const date = (timestamp:number) => new Date(timestamp*1000).toLocaleString(undefined,{month:'short',day:'numeric',hour:'2-digit',minute:'2-digit'});
function measure(value:number,unit:string):string {
  if (!Number.isFinite(value)) return 'Unavailable';
  if (unit==='ratio') return `${(value*100).toFixed(1)}%`;
  if (unit==='bytes' || unit==='bytes/s') {const units=['B','KiB','MiB','GiB','TiB'];let i=0;while (value>=1024 && i<4) {value/=1024;i++;}return `${value.toFixed(1)} ${units[i]}${unit.endsWith('/s')?'/s':''}`;}
  return `${value.toLocaleString(undefined,{maximumFractionDigits:2})}${unit==='count'?'':` ${unit}`}`;
}
function Badge({value}:{value:string}) {return <span className={`badge ${value}`}>{value==='within_observed_limits'?'Within observed limits':title(value)}</span>;}
function Empty({heading,children}:{heading:string;children:ReactNode}) {return <div className="empty"><h3>{heading}</h3><p>{children}</p></div>;}
function Chart({evidence}:{evidence:Evidence}) {
  const points=evidence.points;
  if (!points.length) return null;
  const upper=Math.max(evidence.maximum,evidence.threshold??0,0.01)*1.12;
  const first=points[0].timestamp,last=points[points.length-1].timestamp;
  const x=(t:number)=>48+(t-first)/(last-first||1)*562;
  const y=(v:number)=>150-v/upper*125;
  const path=points.map((p,i)=>`${i?'L':'M'}${x(p.timestamp).toFixed(2)},${y(p.value).toFixed(2)}`).join(' ');
  return <div className="chart"><div className="chart-plot"><svg viewBox="0 0 640 190" role="img" aria-label={`${title(evidence.signal)} over the analysis window. Maximum ${measure(evidence.maximum,evidence.unit)}.`}>
    {[0,0.5,1].map(f=><g key={f}><line x1="48" x2="610" y1={y(upper*f)} y2={y(upper*f)} className="grid-line"/><text x="40" y={y(upper*f)+4} textAnchor="end">{measure(upper*f,evidence.unit)}</text></g>)}
    {evidence.threshold!==null?<line x1="48" x2="610" y1={y(evidence.threshold)} y2={y(evidence.threshold)} className="threshold-line"/>:null}
    <path d={path} className="series-line"/><text x="48" y="176">{date(first)}</text><text x="610" y="176" textAnchor="end">{date(last)}</text>
  </svg></div><div className="chart-legend"><span>Observed maximum per interval</span>{evidence.threshold!==null?<span className="chart-threshold">Threshold {measure(evidence.threshold,evidence.unit)}</span>:null}</div><p className="chart-caption">{evidence.sample_count.toLocaleString()} valid observations · {evidence.source}</p></div>;
}
function EvidencePanel({evidence}:{evidence:Evidence[]}) {
  const [signal,setSignal]=useState('cpu_utilization');
  const selected=evidence.find(e=>e.signal===signal)??evidence[0];
  if (!selected) return <Empty heading="No usable measurements">Check the resource mapping, monitoring endpoint and collection permissions. Sizing is withheld.</Empty>;
  return <section className="evidence-section"><div className="section-heading"><h3>Measurement evidence</h3><label className="signal-select"><span className="sr-only">Metric</span><select value={selected.signal} onChange={e=>setSignal(e.target.value)}>{evidence.map(e=><option key={e.signal} value={e.signal}>{title(e.signal)}</option>)}</select></label></div>
    <div className="measurement-row">{[['Mean',selected.mean],['P95',selected.p95],['P99',selected.p99],['Maximum',selected.maximum]].map(([label,value])=><div key={label}><span>{label}</span><strong>{measure(value as number,selected.unit)}</strong></div>)}</div>
    <Chart evidence={selected}/><div className="table-wrap evidence-table"><table aria-label="Measured signals"><thead><tr><th>Signal</th><th>Mean</th><th>P95</th><th>Maximum</th><th>Coverage</th></tr></thead><tbody>{evidence.map(metric=><tr key={metric.signal} className={selected.signal===metric.signal?'current-metric':''}><td><button className="metric-link" aria-pressed={selected.signal===metric.signal} onClick={()=>setSignal(metric.signal)}>{title(metric.signal)}</button></td><td>{measure(metric.mean,metric.unit)}</td><td>{measure(metric.p95,metric.unit)}</td><td>{measure(metric.maximum,metric.unit)}</td><td>{(metric.coverage*100).toFixed(1)}%</td></tr>)}</tbody></table></div>
    <div className="evidence-foot"><span> {(selected.coverage*100).toFixed(1)}% window coverage</span><span> Last observation {date(selected.last)}</span></div>
    <details className="source-details"><summary>Source, query and recurring patterns</summary><dl><dt>Source</dt><dd>{selected.source}</dd><dt>Observed window</dt><dd>{date(selected.first)} to {date(selected.last)}</dd><dt>Above threshold</dt><dd>{(selected.sustained_fraction*100).toFixed(1)}% of observations</dd><dt>Linear daily trend</dt><dd>{measure(selected.trend_per_day,selected.unit)} / day</dd></dl><pre>{selected.query}</pre>
      <div className="patterns"><div><h4>Hourly means (UTC)</h4><div className="pattern-values">{selected.hourly_means.map((v,i)=><span key={i}>{String(i).padStart(2,'0')}: {v===null?'No data':measure(v,selected.unit)}</span>)}</div></div><div><h4>Weekday means (UTC)</h4>{selected.weekday_means.map((v,i)=><p key={i} className="weekday">{['Mon','Tue','Wed','Thu','Fri','Sat','Sun'][i]} <strong>{v===null?'No data':measure(v,selected.unit)}</strong></p>)}</div></div>
    </details>
  </section>;
}
function FilesystemPanel({analysis}:{analysis:ResourceAnalysis}) {
  const filesystems=analysis.filesystems??[];
  if (!filesystems.length) return null;
  return <section className="evidence-section" aria-label="Filesystem capacity"><div className="section-heading"><h3>Filesystem capacity</h3></div>
    <div className="table-wrap evidence-table"><table aria-label="Filesystem measurements"><thead><tr><th>Mount</th><th>Capacity</th><th>Latest used</th><th>Coverage</th><th>Minimum capacity</th></tr></thead><tbody>{filesystems.map(disk=><tr key={disk.mountpoint}><th scope="row">{disk.mountpoint}</th><td>{measure(disk.capacity_bytes,'bytes')}</td><td>{disk.evidence?.latest_value!==undefined?measure(disk.evidence.latest_value,'ratio'):'Unavailable'}</td><td>{disk.evidence?`${(disk.evidence.coverage*100).toFixed(1)}%`:'Unavailable'}</td><td>{disk.minimum_capacity_bytes!==null&&!disk.blockers.length?measure(disk.minimum_capacity_bytes,'bytes'):'Sizing withheld'}</td></tr>)}</tbody></table></div>
    <p className="chart-caption">Capacity requirements apply to each filesystem. Identify backing volumes and partitions before changing storage.</p>
    {filesystems.map(disk=><details key={disk.mountpoint} className="source-details"><summary>{disk.mountpoint} · Measurements and forecast</summary><dl><dt>Filesystem identity</dt><dd>{disk.filesystem_id||'Unavailable'}</dd>{disk.capacity_changed_at!==null?<><dt>Capacity changed</dt><dd>{date(disk.capacity_changed_at)}</dd></>:null}</dl>{disk.blockers.length?<ul>{disk.blockers.map(blocker=><li key={blocker}>{blocker}</li>)}</ul>:null}{disk.evidence?<EvidencePanel evidence={[disk.evidence]}/>:null}{disk.forecast?<ForecastPanel result={disk.forecast} evidence={disk.evidence?[disk.evidence]:[]}/>:null}</details>)}
  </section>;
}
function RecommendationPanel({recommendation}:{recommendation:Recommendation}) {
  return <section className="recommendation"><div className="section-heading"><h3> Supported recommendation</h3></div><h4>{recommendation.change}</h4>
    <div className="change-grid"><div><h4>Current</h4><ConfigurationValues values={recommendation.current}/></div><div><h4>Proposed evaluation</h4><ConfigurationValues values={recommendation.proposed}/></div></div>
    <p>{recommendation.rationale}</p><p>{recommendation.expected_impact}</p>
    {(['assumptions','risks','alternatives','validation'] as const).map(section=><div key={section} className="recommendation-section"><h4>{section==='validation'?'Before and after applying':title(section)}</h4><ul>{recommendation[section].map(item=><li key={item}>{item}</li>)}</ul></div>)}
  </section>;
}
function ConfigurationValues({values}:{values:Record<string,unknown>}) {
  return <dl>{Object.entries(values).map(([key,value])=><div className="property" key={key}><dt>{key==='vcpus'?'vCPUs':title(key.replace(/_bytes$/, ''))}</dt><dd>{typeof value==='number'&&key.endsWith('_bytes')?measure(value,'bytes'):typeof value==='object'&&value!==null?<pre>{JSON.stringify(value,null,2)}</pre>:String(value??'Unavailable')}</dd></div>)}</dl>;
}
function useResourceEvidence(report:Report,summary:ResourceAnalysis):{analysis:ResourceAnalysis;error:string;loading:boolean} {
  const index=report.resources.indexOf(summary);
  const key=`${report.id}:${index}`;
  const [loaded,setLoaded]=useState<{key:string;analysis:ResourceAnalysis}|null>(null);
  const [error,setError]=useState('');
  useEffect(()=>{const abort=new AbortController();setError('');void api<ResourceAnalysis>(`/reports/${encodeURIComponent(report.id)}/resources/${index}`,{signal:abort.signal}).then(analysis=>setLoaded({key,analysis})).catch(error=>{if(!abort.signal.aborted)setError(error.message);});return()=>abort.abort();},[report.id,index,key]);
  return {analysis:loaded?.key===key?loaded.analysis:summary,error,loading:loaded?.key!==key&&!error};
}
function EvidenceLoading() {return <p className="evidence-loading" role="status">Loading measurements…</p>;}
function FindingDetail({entry,onResource,report,live}:{entry:Entry;onResource:()=>void;report:Report;live:boolean}) {
  const {finding}=entry;
  const {analysis,error,loading}=useResourceEvidence(report,entry.analysis);
  return <article className="detail-panel" aria-label="Finding details"><header className={`finding-header ${finding.severity==='critical'?'coral':'ink'}`}><div className="detail-top"><div><p className="resource-context">{analysis.resource.service} · {analysis.resource.name}</p><h2>{finding.title}</h2></div><Badge value={finding.severity}/></div>
    <p className="detail-description">{finding.description}</p><div className="finding-decision"><span>{finding.recommendation?'Recommendation supported':finding.blockers.length?'Sizing withheld':'Review required'} · {title(finding.confidence)} confidence</span><button className="secondary" onClick={onResource}>Inspect resource</button></div></header><div className="detail-body">
    {live?<LiveMetrics resource={analysis.resource}/>:null}
    {finding.blockers.length?<section className="blockers"><h3> Why sizing is withheld</h3><ul>{finding.blockers.slice(0,1).map(blocker=><li key={blocker}>{blocker}</li>)}</ul>{finding.blockers.length>1?<details className="remaining-blockers"><summary>{finding.blockers.length-1} more evidence requirements</summary><ul>{finding.blockers.slice(1).map(blocker=><li key={blocker}>{blocker}</li>)}</ul></details>:null}</section>:null}
    {error?<p className="error" role="alert">Evidence could not be loaded: {error}</p>:loading?<EvidenceLoading/>:<><EvidencePanel evidence={analysis.evidence}/><FilesystemPanel analysis={analysis}/>{analysis.forecast?<ForecastPanel result={analysis.forecast} evidence={analysis.evidence}/>:null}</>}
    {finding.recommendation?<RecommendationPanel recommendation={finding.recommendation}/>:null}
  </div></article>;
}
function ResourceDetail({analysis:summary,report,live}:{analysis:ResourceAnalysis;report:Report;live:boolean}) {
  const {analysis,error,loading}=useResourceEvidence(report,summary);
  return <article className="detail-panel"><header className="finding-header ink"><div className="detail-top"><div><p className="resource-context">{analysis.resource.service} · {analysis.resource.region}</p><h2>{analysis.resource.name}</h2></div><Badge value={analysis.status}/></div><p className="resource-id">{analysis.resource.id}</p></header><div className="detail-body">{live?<LiveMetrics resource={analysis.resource}/>:null}{error?<p className="error" role="alert">Evidence could not be loaded: {error}</p>:loading?<EvidenceLoading/>:<><EvidencePanel evidence={analysis.evidence}/><FilesystemPanel analysis={analysis}/>{analysis.forecast?<ForecastPanel result={analysis.forecast} evidence={analysis.evidence}/>:null}</>}
    <section className="resource-properties"><h3>Configuration and limits</h3><ConfigurationValues values={{...analysis.resource.properties,account:analysis.resource.account,type:analysis.resource.kind}}/></section>
    {analysis.findings.map(f=><section className="resource-finding" key={f.id}><Badge value={f.severity}/><h3>{f.title}</h3><p>{f.description}</p>{f.blockers.length?<ul>{f.blockers.map(b=><li key={b}>{b}</li>)}</ul>:null}{f.recommendation?<RecommendationPanel recommendation={f.recommendation}/>:null}</section>)}
  </div></article>;
}

export default function App() {
  const menu=useRef<HTMLDialogElement>(null);
  const [auth,setAuth]=useState<AuthConfig|null>(null),[needsSignIn,setNeedsSignIn]=useState(false);
  const [report,setReport]=useState<Report|null>(null),[summaries,setSummaries]=useState<ReportSummary[]>([]),[status,setStatus]=useState<Status|null>(null);
  const [viewingHistory,setViewingHistory]=useState(false);
  const [page,setPage]=useState<Page>('findings'),[query,setQuery]=useState(''),[filter,setFilter]=useState('all'),[service,setService]=useState('all');
  const [selectedFinding,setSelectedFinding]=useState(''),[selectedResource,setSelectedResource]=useState('');
  const [error,setError]=useState(''),[loading,setLoading]=useState(true),[job,setJob]=useState<Job|null>(null),[runPending,setRunPending]=useState(false);
  async function refresh() {
    const [latest,state,history]=await Promise.all([api<Report|null>('/reports/latest'),api<Status>('/status'),api<ReportSummary[]>('/reports')]);
    setReport(latest);setStatus(state);setSummaries(history);
    if (state.running) {const jobs=await api<Job[]>('/jobs');setJob(jobs.find(j=>j.status==='running')??null);}
  }
  useEffect(()=>{let active=true;void (async()=>{
    try {const config=await api<AuthConfig>('/auth/config');if (!active) return;setAuth(config);if (!config.demo && !config.local_test && !(await finishSignIn(config))) {setNeedsSignIn(true);return;}await refresh();}
    catch(e) {if (active) setError(e instanceof Error?e.message:'Could not connect to the infrastructure service');}
    finally {if (active) setLoading(false);}
  })();return()=>{active=false;};},[]);
  useEffect(()=>{const expired=()=>{setNeedsSignIn(true);setReport(null);setStatus(null);setError('Your session expired. Sign in again to continue.');};window.addEventListener('infra:unauthorized',expired);return()=>window.removeEventListener('infra:unauthorized',expired);},[]);
  useEffect(()=>{
    if (!job || job.status!=='running') return;
    let active=true;
    const timer=setInterval(()=>{void api<Job[]>('/jobs').then(async jobs=>{if (!active) return;const current=jobs.find(j=>j.id===job.id);if (!current) throw new Error('Analysis job could not be found');setJob(current);if (current.status==='completed') {await refresh();} else if (current.status==='failed') {setError(current.error??'Analysis failed');setStatus(previous=>previous?{...previous,running:false}:previous);}}).catch(e=>{if (active) setError(e.message);});},2000);
    return()=>{active=false;clearInterval(timer);};
  },[job?.id,job?.status]);
  useEffect(()=>{if(!status||viewingHistory)return;const timer=setInterval(()=>{if(document.visibilityState==='visible')void refresh().catch(error=>setError(error.message));},15000);return()=>clearInterval(timer);},[!!status,viewingHistory]);
  async function run() {
    setViewingHistory(false);
    setRunPending(true);setError('');try {const result=await api<Job>('/analysis',{method:'POST'});setJob(result);setStatus(s=>s?{...s,running:true}:s);}catch(e){setError(e instanceof Error?e.message:'Could not start analysis');}finally{setRunPending(false);}
  }
  async function openReport(id:string) {setViewingHistory(true);setError('');try {setReport(await api<Report>(`/reports/${encodeURIComponent(id)}`));setPage('findings');setSelectedFinding('');}catch(e){setError(e instanceof Error?e.message:'Report could not be opened');}}
  async function exportReport() {if (!report) return;try {const full=await api<Report>(`/reports/${encodeURIComponent(report.id)}/export`);const url=URL.createObjectURL(new Blob([JSON.stringify(full,null,2)],{type:'application/json'}));const link=document.createElement('a');link.href=url;link.download=`infra-report-${report.id}.json`;link.click();URL.revokeObjectURL(url);}catch(error){setError(error instanceof Error?error.message:'Report could not be exported');}}
  const allEntries:Entry[]=report?.resources.flatMap(analysis=>analysis.findings.map(finding=>({finding,analysis})))??[];
  const entries=allEntries.filter(({finding,analysis})=>{
    const match=`${finding.title} ${finding.description} ${analysis.resource.name} ${analysis.resource.service}`.toLowerCase().includes(query.toLowerCase());
    return match && (filter==='all'||(filter==='supported'?finding.recommendation!==null:finding.category==='coverage'));
  }).sort((a,b)=>({critical:0,warning:1,info:2}[a.finding.severity]??3)-({critical:0,warning:1,info:2}[b.finding.severity]??3));
  const selected=entries.find(e=>e.finding.id===selectedFinding)??entries[0];
  const resourceList=report?.resources.filter(r=>(service==='all'||r.resource.service===service)&&`${r.resource.name} ${r.resource.id}`.toLowerCase().includes(query.toLowerCase()))??[];
  const resource=resourceList.find(r=>resourceKey(r.resource)===selectedResource)??resourceList[0];
  const recommendations=allEntries.filter(e=>e.finding.recommendation).length;
  const pressured=report?.resources.filter(r=>r.status==='critical'||r.status==='warning').length??0;
  const incomplete=report?.resources.filter(r=>r.missing_signals.length>0||r.findings.some(f=>f.category==='coverage')).length??0;
  if (loading) return <div className="boot"><img className="boot-logo" src="/logo.png" alt="" width="64" height="64"/><h1>Infra Agent</h1><p> Connecting to infrastructure evidence…</p></div>;
  if (needsSignIn || !status) return <div className="boot"><img className="boot-logo" src="/logo.png" alt="" width="64" height="64"/><h1>Infra Agent</h1><p>Sign in to review your infrastructure.</p>{error?<div className="error" role="alert">{error}</div>:null}{auth&&!auth.demo&&!auth.local_test?<button className="primary" onClick={()=>void signIn(auth).catch(e=>setError(e.message))}>Sign in </button>:<button className="primary" onClick={()=>{setLoading(true);void refresh().then(()=>setError('')).catch(e=>setError(e.message)).finally(()=>setLoading(false));}}>Retry connection</button>}</div>;
  const nav:[Page,string][]=[['findings','Findings'],['resources','Resources'],['reports','Reports'],['settings','Settings']];
  const navigation=nav.map(([id,label])=><button key={id} className={page===id?'nav-item active':'nav-item'} aria-current={page===id?'page':undefined} onClick={()=>{setPage(id);setQuery('');menu.current?.close();}}>{label}</button>);
  return <div className="app-shell"><a className="skip-link" href="#main">Skip to analysis</a><header className="app-header"><a className="brand" href="#findings" onClick={()=>setPage('findings')}><img className="brand-logo" src="/logo.png" alt="" width="32" height="32"/><span>Infra Agent</span></a>
    <nav className="desktop-navigation" aria-label="Main navigation">{navigation}</nav>
    <div className="header-actions">{report?.synthetic||status.demo?<span className="badge info">Demo data</span>:null}<ThemeToggle/>{!auth?.demo&&!auth?.local_test&&auth?<button className="icon-button desktop-only" aria-label="Sign out" onClick={()=>signOut(auth)}>Sign out</button>:null}<button className="mobile-menu-button" aria-haspopup="dialog" onClick={()=>menu.current?.showModal()}>Menu</button></div>
  </header><dialog ref={menu} className="mobile-navigation" aria-label="Navigation"><div className="mobile-navigation-heading"><span>Infra Agent</span><button className="secondary" onClick={()=>menu.current?.close()}>Close menu</button></div><nav aria-label="Main navigation">{navigation}</nav>{!auth?.demo&&!auth?.local_test&&auth?<button className="secondary" onClick={()=>signOut(auth)}>Sign out</button>:null}</dialog><div className="main-shell">
    <main id="main"><div className="page-heading"><div><h1>{page==='findings'?'Findings':page==='resources'?'Resources':page==='reports'?'Reports':'Settings'}</h1>{report&&(page==='findings'||page==='resources')?<div className="report-context"><span>{viewingHistory?'Historical report':'Latest report'} · {date(report.created_at)}</span><span>{Math.round((report.created_at-report.window_start)/86400)}-day window</span>{viewingHistory?<button className="text-button" onClick={()=>{setViewingHistory(false);void refresh().catch(e=>setError(e.message));}}>View latest</button>:null}</div>:null}</div><div className="heading-actions">{report&&page!=='settings'?<button className="secondary" onClick={exportReport}> Export report</button>:null}{status.administrator&&page!=='settings'?<button className="primary" onClick={()=>void run()} disabled={runPending||status.running}> {status.running?'Analyzing…':'Run analysis'}</button>:null}</div></div>
    {error?<div className="error" role="alert"><span>{error}</span><button aria-label="Dismiss error" onClick={()=>setError('')}>Dismiss</button></div>:null}
    {job?.status==='running'?<div className="job-status" role="status"> Analysis in progress · {job.completed_resources} of {job.total_resources||'discovering'} resources complete</div>:null}
    {page==='settings'?<SettingsPage status={status} onJob={next=>{setJob(next);setStatus(previous=>previous?{...previous,running:true}:previous);}}/>:page==='reports'?<section className="report-history">{summaries.length?<div className="table-wrap"><table><thead><tr><th>Generated</th><th>Resources</th><th>Findings</th><th>Recommendations</th><th>Collection issues</th><th>Report</th></tr></thead><tbody>{summaries.map(summary=><tr key={summary.id}><td>{date(summary.created_at)}{summary.synthetic?<small>Synthetic</small>:null}</td><td>{summary.resources}</td><td>{summary.findings}</td><td>{summary.recommendations}</td><td>{summary.issues}</td><td><button className="text-button" onClick={()=>void openReport(summary.id)}>Open report </button></td></tr>)}</tbody></table></div>:<Empty heading="No reports yet">Run an analysis to create the first evidence snapshot.</Empty>}</section>:!report?.resources.length?<Empty heading="Ready for the first analysis">Set up AWS monitoring to discover resources and collect evidence.<button className="primary" onClick={()=>setPage('settings')}>Set up AWS monitoring</button></Empty>:<>
      <div className="summary-strip"><div><span>Resources analyzed</span><strong>{report.resources.length}</strong></div><div><span>Under pressure</span><strong className={pressured?'warning-text':''}>{pressured}</strong></div><div><span>Recommendations</span><strong className={recommendations?'supported-text':''}>{recommendations}</strong></div><div><span>Incomplete evidence</span><strong>{incomplete}</strong></div></div>
      {report.issues.length?<details className="collection-issues"><summary> {report.issues.length} collection {report.issues.length===1?'issue':'issues'} · some evidence may be unavailable</summary><ul>{report.issues.map((issue,i)=><li key={i}><strong>{issue.source}</strong> {issue.message}</li>)}</ul></details>:null}
      <div className="review-toolbar"><div className="filter-tabs" role="group" aria-label={page==='findings'?'Finding filters':'Service filters'}>{page==='findings'?(['all','supported','coverage'] as const).map(f=><button className={filter===f?'selected':''} key={f} aria-pressed={filter===f} onClick={()=>setFilter(f)}>{f==='all'?'All findings':f==='supported'?'Supported changes':'Missing evidence'} <span>{f==='all'?allEntries.length:f==='supported'?recommendations:allEntries.filter(e=>e.finding.category==='coverage').length}</span></button>):<label> Service<select value={service} onChange={e=>setService(e.target.value)}><option value="all">All services</option>{['EC2','EKS','ECS','EBS','S3','RDS','EFS'].map(s=><option key={s}>{s}</option>)}</select></label>}</div><label className="search"><input type="search" aria-label={page==='findings'?'Search findings':'Search resources'} placeholder={page==='findings'?'Search findings or resources':'Search resources'} value={query} onChange={e=>setQuery(e.target.value)}/></label></div>
      <div className="review-layout"><section className="review-list" aria-label={page==='findings'?'Findings':'Resources'}><div className="list-heading"><span>{page==='findings'?'Findings':'Resources'}</span><span>{page==='findings'?entries.length:resourceList.length}</span></div>{page==='findings'?(entries.length?entries.map(entry=><button key={entry.finding.id} className={`finding-row ${selected?.finding.id===entry.finding.id?'selected':''}`} onClick={()=>setSelectedFinding(entry.finding.id)} aria-pressed={selected?.finding.id===entry.finding.id}><div className="row-meta"><span>{entry.analysis.resource.service} · {entry.analysis.resource.name}</span><Badge value={entry.finding.severity}/></div><h3>{entry.finding.title}</h3><div className="row-foot"><span>{entry.finding.recommendation?'Recommendation available':entry.finding.blockers.length?'Needs more evidence':'Review measurements'}</span></div></button>):<Empty heading="No matching findings">Adjust the filters or search.</Empty>):resourceList.length?resourceList.map(analysis=><button className={`finding-row ${resource && resourceKey(resource.resource)===resourceKey(analysis.resource)?'selected':''}`} key={resourceKey(analysis.resource)} aria-pressed={resource && resourceKey(resource.resource)===resourceKey(analysis.resource)} onClick={()=>setSelectedResource(resourceKey(analysis.resource))}><div className="row-meta"><span>{analysis.resource.service} · {analysis.resource.region}</span></div><h3>{analysis.resource.name}</h3><div className="row-foot"><span>{analysis.resource.kind}</span><Badge value={analysis.status}/></div></button>):<Empty heading="No matching resources">Adjust the service filter or search.</Empty>}</section>
      {page==='findings'?(selected?<FindingDetail entry={selected} report={report} live={!viewingHistory&&!report.synthetic} onResource={()=>{setSelectedResource(resourceKey(selected.analysis.resource));setPage('resources');setQuery('');setService('all');}}/>:<div className="detail-panel"><Empty heading="Select a finding">Its measurements and reasoning will appear here.</Empty></div>):resource?<ResourceDetail analysis={resource} report={report} live={!viewingHistory&&!report.synthetic}/>:null}
      </div></>}
    </main></div></div>;
}
