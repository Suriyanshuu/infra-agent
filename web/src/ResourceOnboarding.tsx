import { useState } from 'react';
import { api } from './api';
import ResourceConnections from './ResourceConnections';
import type { Job, Resource, Status, Account, Configuration } from './types';

export type RegistrationResult={configuration:Configuration;job:Job|null;analysis_error:string|null;registered:number;analysis_queued:boolean};
const services=['EC2','EKS','ECS','EBS','S3','RDS','EFS'];
function download(name:string,value:string,type='text/plain') {
  const url=URL.createObjectURL(new Blob([value],{type}));const link=document.createElement('a');link.href=url;link.download=name;link.click();URL.revokeObjectURL(url);
}
export function AccountInputs({accounts,onChange,disabled}:{accounts:Account[];onChange:(accounts:Account[])=>void;disabled:boolean}) {
  function edit(index:number,key:keyof Account,value:string) {onChange(accounts.map((account,i)=>i===index?{...account,[key]:key==='name'?value:(value||null)}:account));}
  return <div className="account-inputs"><p className="muted">An empty role ARN uses the backend's AWS identity. Other accounts require an assumable read-only role.</p>{accounts.map((account,index)=><div className="account-row" key={index}><label>Account connection name<input required disabled={disabled} value={account.name} onChange={e=>edit(index,'name',e.target.value)}/></label><label>Read-only role ARN (optional)<input disabled={disabled} value={account.role_arn??''} placeholder="arn:aws:iam::123456789012:role/InfraReadOnly" onChange={e=>edit(index,'role_arn',e.target.value)}/></label><label>External ID (optional)<input disabled={disabled} value={account.external_id??''} onChange={e=>edit(index,'external_id',e.target.value)}/></label><button type="button" className="icon-button" aria-label={`Remove account ${index+1}`} disabled={disabled||accounts.length===1} onClick={()=>onChange(accounts.filter((_,i)=>i!==index))}>Remove</button></div>)}<button type="button" className="text-button" disabled={disabled||accounts.length>=20} onClick={()=>onChange([...accounts,{name:`account-${accounts.length+1}`,role_arn:null,external_id:null}])}> Add account connection</button></div>;
}
export default function ResourceOnboarding({config,status,onSaved}:{config:Configuration;status:Status;onSaved:(result:RegistrationResult)=>void}) {
  const [open,setOpen]=useState(false),[saving,setSaving]=useState(false),[error,setError]=useState(''),[message,setMessage]=useState(''),[bulk,setBulk]=useState(false),[importText,setImportText]=useState(''),[revision,setRevision]=useState(0);
  const [service,setService]=useState('EC2'),[id,setId]=useState(''),[name,setName]=useState(''),[account,setAccount]=useState(''),[region,setRegion]=useState(config.regions[0]??'us-east-1'),[kind,setKind]=useState(''),[target,setTarget]=useState(''),[properties,setProperties]=useState('{}'),[vcpus,setVcpus]=useState(''),[memory,setMemory]=useState(''),[architecture,setArchitecture]=useState('');
  const locked=!!status.local_test;
  async function register(event:React.FormEvent) {
    event.preventDefault();setError('');setMessage('');setSaving(true);
    try {
      const extra:unknown=JSON.parse(properties);if(!extra||typeof extra!=='object'||Array.isArray(extra))throw new Error('Properties must be a JSON object.');
      const resource:Resource={id:id.trim(),name:name.trim(),service,account:account.trim(),region:region.trim(),kind:kind.trim(),properties:{...extra,...(vcpus?{vcpus:Number(vcpus)}:{}),...(memory?{memory_bytes:Number(memory)*1024**3}:{}),...(architecture?{architecture}:{}),...(target.trim()?{collector_target:target.trim()}:{})}};
      const result=await api<RegistrationResult>('/onboarding',{method:'POST',body:JSON.stringify({resource})});onSaved(result);setRevision(v=>v+1);
      setMessage(result.analysis_error?`Resource saved. Analysis could not start: ${result.analysis_error}. Use Run analysis.`:result.analysis_queued?'Resource registered. Analysis queued.':'Resource registered. Analysis started.');setOpen(false);setId('');setName('');setTarget('');setProperties('{}');setVcpus('');setMemory('');setArchitecture('');
    }catch(e){setError(e instanceof Error?e.message:'Resource could not be added');}finally{setSaving(false);}
  }
  async function importResources() {
    setError('');setMessage('');setSaving(true);
    try {
      const resources:unknown=JSON.parse(importText);
      if(!Array.isArray(resources)||!resources.length||resources.length>500)throw new Error('Supply an array of 1–500 resources.');
      const result=await api<RegistrationResult>('/onboarding',{method:'POST',body:JSON.stringify({resources})});onSaved(result);setRevision(v=>v+1);
      setMessage(result.analysis_error?`${result.registered} resources saved. Analysis could not start: ${result.analysis_error}`:`${result.registered} resources registered. Analysis ${result.analysis_queued?'queued':'started'}.`);setBulk(false);setImportText('');
    }catch(e){setError(e instanceof Error?e.message:'Import failed');}finally{setSaving(false);}
  }
  async function exportTargets() {try {const targets=await api<unknown>('/collector-targets');download('infra-collector-targets.json',JSON.stringify(targets,null,2),'application/json');}catch(e){setError(e instanceof Error?e.message:'Could not export targets');}}
  async function collectorEnvironment(resource:Resource) {
    const index=config.resources.findIndex(r=>r.account===resource.account&&r.region===resource.region&&r.service===resource.service&&r.id===resource.id);
    if(resource.service==='EC2') {
      try {const setup=await api<{filename:string;script:string}>(`/collector-setup/${encodeURIComponent(`${resource.account}:${resource.region}:${resource.service}:${resource.id}`)}`);download(setup.filename,setup.script,'text/x-shellscript');setMessage('Run the setup script on this node with its Linux collector binary: sudo bash node-setup.sh /path/to/infra-collector');}
      catch(e){setError(e instanceof Error?e.message:'Could not download setup script');}
    }else{
      const env={INFRA_RESOURCE_ID:resource.id,INFRA_ACCOUNT:resource.account,INFRA_REGION:resource.region,INFRA_BIND:'0.0.0.0:9108',INFRA_INTERVAL_SECONDS:'30',INFRA_MOUNTS:'/'};
      download(`collector-${index}.env`,Object.entries(env).map(([key,value])=>`${key}=${JSON.stringify(value)}`).join('\n')+'\n');
      setMessage('Use the EKS DaemonSet or ECS sidecar deployment with these identity settings.');
    }
  }
  return <section className="settings-form onboarding-panel" aria-label="Resource onboarding"><div className="settings-heading"><div><h2>Resource connections</h2><p>Check collection status or register resources manually.</p></div><div className="setup-actions"><button type="button" className="secondary" disabled={locked||saving} onClick={()=>{setBulk(!bulk);setOpen(false);setError('');}}>{bulk?'Cancel import':'Import resources'}</button><button className="primary" type="button" disabled={locked||saving} onClick={()=>{setOpen(!open);setBulk(false);setError('');}}> {open?'Cancel':'Add resource'}</button></div></div>
    {bulk?<form className="onboarding-fields" onSubmit={e=>{e.preventDefault();void importResources();}}><div className="settings-heading"><h3>Import resources</h3><button type="button" className="text-button" onClick={()=>download('resources.json',JSON.stringify([{id:'i-0123456789abcdef0',name:'app-node',service:'EC2',account:'123456789012',region:config.regions[0]??'us-east-1',kind:'t3.micro',properties:{collector_target:'10.0.1.20:9108'}}],null,2),'application/json')}>Download template</button></div><label>Resource inventory file<input className="inventory-file" type="file" accept=".json,application/json" onChange={e=>{const file=e.target.files?.[0];if(file){if(file.size>2*1024*1024){setError('Inventory file must be at most 2 MiB.');return;}void file.text().then(setImportText).catch(()=>setError('Could not read inventory file.'));}}}/></label><label>Resource inventory JSON<textarea required rows={8} spellCheck={false} value={importText} onChange={e=>setImportText(e.target.value)}/></label><p className="muted">Up to 500 resources per import. Review identities and collector addresses before registering.</p><button className="primary" disabled={saving}>{saving?'Registering…':'Import and analyze'}</button></form>:null}
    {message?<p className="success" role="status"> {message}</p>:null}{error?<div className="error" role="alert">{error}</div>:null}
    {open?<form className="onboarding-fields" onSubmit={e=>void register(e)}><div className="form-grid"><label>Resource service<select value={service} onChange={e=>setService(e.target.value)}>{services.map(value=><option key={value}>{value}</option>)}</select></label><label>Resource ID or ARN<input required maxLength={1024} value={id} placeholder="i-0123456789abcdef0" onChange={e=>setId(e.target.value)}/></label><label>Display name<input required maxLength={256} value={name} placeholder="payments-api" onChange={e=>setName(e.target.value)}/></label><label>AWS account ID<input required pattern="[0-9]{12}" inputMode="numeric" value={account} placeholder="123456789012" onChange={e=>setAccount(e.target.value)}/></label><label>Resource region<input required value={region} onChange={e=>setRegion(e.target.value)}/></label><label>Resource type<input required value={kind} placeholder={service==='EC2'?'t3.micro':'Resource type or class'} onChange={e=>setKind(e.target.value)}/></label><label>Collector address (optional)<input value={target} placeholder="10.0.1.20:9108" onChange={e=>setTarget(e.target.value)}/><small>Must be reachable from Prometheus.</small></label></div><div className="form-grid capacity-inputs"><label>vCPUs (optional)<input type="number" min="1" step="1" value={vcpus} onChange={e=>setVcpus(e.target.value)}/></label><label>Memory GiB (optional)<input type="number" min="0.01" step="any" value={memory} onChange={e=>setMemory(e.target.value)}/></label><label>Architecture (optional)<select value={architecture} onChange={e=>setArchitecture(e.target.value)}><option value="">Use AWS discovery</option><option value="x86_64">x86_64</option><option value="arm64">arm64</option></select></label></div><details className="advanced-settings"><summary>Resource properties and metric identity</summary><p>Workload labels include namespace, pod_name and cluster_name.</p><label>Resource properties JSON<textarea rows={5} spellCheck={false} value={properties} onChange={e=>setProperties(e.target.value)}/></label></details><button className="primary" disabled={saving}> {saving?'Registering…':'Register and analyze'}</button></form>:null}
    <ResourceConnections revision={revision+config.resources.length} onCollector={collectorEnvironment}/>
    <details className="advanced-settings"><summary>Prometheus target export</summary><p>Use the exported targets file when configuring Prometheus file discovery.</p><button type="button" className="text-button" onClick={()=>void exportTargets()}> Export Prometheus targets</button></details>
  </section>;
}
