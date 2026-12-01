import { useState } from 'react';
import { api } from './api';
import type { Configuration, Job, Status } from './types';

const services = ['EC2', 'EKS', 'ECS', 'EBS', 'S3', 'RDS', 'EFS'];
type Checks = { aws: string; inventory: string; prometheus: string; account_id: string | null; message: string };
const stateLabel = (state: string) => ({ connected: 'Connected', verified: 'Verified', unverified: 'Not verified', failed: 'Failed', unavailable: 'Unavailable' }[state] ?? state);

export default function DeploymentSetup({ config, status, onJob }: { config: Configuration; status: Status; onJob: (job: Job) => void }) {
  const [regions, setRegions] = useState(config.regions.join(', '));
  const [selected, setSelected] = useState(config.discovery.services);
  const [tagKey, setTagKey] = useState(config.discovery.ec2_tag_key ?? 'InfraAgent');
  const [tagValue, setTagValue] = useState(config.discovery.ec2_tag_value ?? 'enabled');
  const [busy, setBusy] = useState(''), [error, setError] = useState(''), [message, setMessage] = useState('');
  const [checks, setChecks] = useState<Checks | null>(null);
  const [step, setStep] = useState(0);
  const regionList = regions.split(',').map(value => value.trim());
  const cloudFormationUrl = `https://console.aws.amazon.com/cloudformation/home?region=${encodeURIComponent(regionList[0] || 'us-east-1')}#/stacks/create/template`;

  async function template(kind: 'environment' | 'collectors') {
    setBusy(kind); setError(''); setMessage('');
    try {
      if (!regionList.length || regionList.length > 30 || new Set(regionList).size !== regionList.length || regionList.some(region => !/^[a-z]{2}(?:-[a-z]+)+-[0-9]+$/.test(region))) throw new Error('Enter 1–30 distinct AWS regions, separated by commas.');
      if (!selected.length) throw new Error('Choose at least one service to analyze.');
      if (!/^[A-Za-z0-9_./:=+-]{1,128}$/.test(tagKey) || tagKey.startsWith('aws:') || !/^[A-Za-z0-9_./:=+-]{1,256}$/.test(tagValue)) throw new Error('Enter a valid EC2 tag key and value. Use letters, numbers or _./:=+-.');
      const value = await api<{ Parameters: Record<string, { Default?: string }> }>(`/deployment/templates/${kind}`);
      value.Parameters.CollectorTagKey.Default = tagKey;
      value.Parameters.CollectorTagValue.Default = tagValue;
      if (kind === 'environment') {
        value.Parameters.DiscoveryRegions.Default = regionList.join(',');
        value.Parameters.DiscoveryServices.Default = services.filter(service => selected.includes(service)).join(',');
      }
      const url = URL.createObjectURL(new Blob([JSON.stringify(value, null, 2)], { type: 'application/json' }));
      const link = document.createElement('a'); link.href = url;
      link.download = kind === 'environment' ? 'customer-environment.json' : 'collector-rollout.json';
      link.click(); URL.revokeObjectURL(url);
      setMessage(`${kind === 'environment' ? 'Environment' : 'Collector'} template downloaded. Review and upload it in AWS CloudFormation.`);
    } catch (error) { setError(error instanceof Error ? error.message : 'Could not prepare deployment template.'); }
    finally { setBusy(''); }
  }

  async function verify() {
    setBusy('verify'); setError(''); setMessage(''); setChecks(null);
    try {
      const account = config.accounts.find(account => !account.role_arn) ?? { name: 'Deployment instance role', role_arn: null, external_id: null };
      setChecks(await api<Checks>('/connections/check', { method: 'POST', body: JSON.stringify({ account: { ...account, name: account.name || 'Deployment instance role' }, regions: config.regions, prometheus_url: config.prometheus_url }) }));
    } catch (error) { setError(error instanceof Error ? error.message : 'Could not verify deployment.'); }
    finally { setBusy(''); }
  }

  async function discover() {
    setBusy('discover'); setError(''); setMessage('');
    try { onJob(await api<Job>('/analysis', { method: 'POST' })); setMessage('Discovery and analysis started. Check Resource connections for collection status.'); }
    catch (error) { setError(error instanceof Error ? error.message : 'Could not start discovery.'); }
    finally { setBusy(''); }
  }

  return <section className="settings-form deployment-setup" aria-label="AWS deployment">
    <div className="settings-heading"><div><h2>AWS monitoring</h2><p>Review discovery scope and check your monitoring connection.</p></div><div className="setup-actions"><button className="secondary" type="button" disabled={!!busy || status.local_test} onClick={() => void verify()}>{busy === 'verify' ? <> Verifying…</> : 'Verify deployment'}</button><button className="primary" type="button" disabled={!!busy || status.local_test || !config.aws_enabled || status.running} onClick={() => void discover()}>{busy === 'discover' ? 'Starting…' : 'Discover now'}</button></div></div>
    <dl className="deployment-scope"><div><dt>Discovery</dt><dd>{config.aws_enabled ? config.discovery.services.join(', ') : 'Not enabled'}</dd></div><div><dt>Regions</dt><dd>{config.regions.join(', ')}</dd></div>{config.discovery.ec2_tag_key ? <div><dt>EC2 opt-in tag</dt><dd><code>{config.discovery.ec2_tag_key}={config.discovery.ec2_tag_value}</code></dd></div> : null}</dl>
    {checks ? <section className="connection-checks" aria-label="Deployment checks"><dl><div><dt>AWS identity{checks.account_id ? ` · ${checks.account_id}` : ''}</dt><dd>{stateLabel(checks.aws)}</dd></div><div><dt>EC2 discovery access</dt><dd>{stateLabel(checks.inventory)}</dd></div><div><dt>Prometheus</dt><dd>{stateLabel(checks.prometheus)}</dd></div></dl><p role={checks.aws === 'failed' || checks.inventory === 'failed' ? 'alert' : 'status'}>{checks.message}</p></section> : null}
    {error ? <p className="error" role="alert">{error}</p> : null}{message ? <p className="success" role="status">{message}</p> : null}
    <details className="deployment-guide" open={!config.aws_enabled && !status.local_test || undefined}>
      <summary>Deploy an AWS environment</summary>
      <p className="setup-intro">Prepare a deployment template, approve it in AWS, then add instance measurements.</p>
      <nav className="deployment-navigation" aria-label="Deployment steps">{['Prepare deployment','Approve in AWS','Add EC2 measurements'].map((label,index)=><button key={label} type="button" className={step===index?'selected':''} aria-pressed={step===index} onClick={()=>setStep(index)}><span aria-hidden="true">{index+1}</span>{label}</button>)}</nav>
      <ol className="deployment-steps">
        <li hidden={step!==0}><h3>Prepare the deployment</h3><p>Choose what to monitor. The template creates the app, Prometheus, encrypted storage and an HTTPS console with MFA sign-in.</p>
          <div className="form-grid"><label>Deployment regions<input value={regions} onChange={event => setRegions(event.target.value)} placeholder="us-east-1, eu-west-1" /></label><div className="deployment-services" role="group" aria-label="Services to analyze"><span>Services to analyze</span><div>{services.map(service => <label key={service}><input type="checkbox" checked={selected.includes(service)} onChange={event => setSelected(event.target.checked ? [...selected, service] : selected.filter(value => value !== service))} />{service}</label>)}</div></div></div>
          <div className="form-grid deployment-tag"><label>EC2 tag key<input value={tagKey} maxLength={128} onChange={event => setTagKey(event.target.value)} /></label><label>EC2 tag value<input value={tagValue} maxLength={256} onChange={event => setTagValue(event.target.value)} /></label></div>
          <p className="muted">Only EC2 instances with this tag are selected. Managed services use the account, regions and services above.</p>
          <button className="primary" type="button" disabled={!!busy} onClick={() => void template('environment')}>{busy === 'environment' ? 'Preparing…' : 'Download environment template'}</button>
          <details className="deployment-permissions"><summary>Permissions and prerequisites</summary><p>Inventory and CloudWatch permissions are read-only. The app cannot resize resources or install collectors on your fleet. It does not read S3 object contents.</p><p>The central host also receives Systems Manager maintenance access, permission to report its bootstrap status, and optional access to pull its application image from a specified ECR repository.</p><p>Have your VPC and subnets, ACM certificate, DNS name, administrator email and approved image digests ready. Private subnets need outbound HTTPS for packages, images and AWS APIs. The console is internal by default; access it through your existing private network.</p><p>The release publisher supplies the application image and collector binaries. Review the template before approving IAM creation.</p></details>
        </li>
        <li hidden={step!==1}><h3>Approve in AWS</h3><p>Upload the downloaded template to CloudFormation in your account. Review the network, release inputs and IAM policy, then create the stack. Open the ConsoleUrl output when deployment completes.</p><a className="primary" href={cloudFormationUrl} target="_blank" rel="noopener noreferrer">Open AWS CloudFormation</a><p className="muted">Permissions are approved in your AWS account. This console does not need your AWS access keys.</p></li>
        <li hidden={step!==2}><h3>Add EC2 measurements</h3><p>For guest memory and filesystem measurements, tag Linux instances with <code>{tagKey}={tagValue}</code>. Deploy the optional collector stack in each monitored region, using the same tag and the environment stack’s collector source output.</p><button className="primary" type="button" disabled={!!busy} onClick={() => void template('collectors')}>{busy === 'collectors' ? 'Preparing…' : 'Download collector template'}</button><details className="deployment-permissions"><summary>Collector requirements</summary><p>Nodes need Systems Manager, AWS CLI and read access to your approved binary release in S3. Collector installation starts only when you enable it in the AWS stack. New eligible nodes join automatically. Check scraping in Resource connections.</p><p>Private routing is required between Prometheus and collectors. Other regions use a private source address instead of a regional security group. EKS and ECS workload metrics use your existing Prometheus integration or the supplied DaemonSet and sidecar deployments.</p></details></li>
      </ol>
      <div className="deployment-footer"><span className="muted">Step {step+1} of 3</span><div>{step>0?<button type="button" className="secondary" onClick={()=>setStep(step-1)}>Back</button>:null}{step<2?<button type="button" className="secondary" onClick={()=>setStep(step+1)}>Continue</button>:null}</div></div>
    </details>
  </section>;
}
