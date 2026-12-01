import { test, expect } from '@playwright/test';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

test('theme follows the system until a keyboard choice persists across reload',async({page})=>{
  const errors:string[]=[];page.on('console',message=>{if(message.type()==='error') errors.push(message.text());});
  await page.emulateMedia({colorScheme:'dark'});await page.goto('/');
  await expect(page.getByRole('switch',{name:'Dark mode'})).toBeChecked();
  await page.emulateMedia({colorScheme:'light',reducedMotion:'reduce'});
  const toggle=page.getByRole('switch',{name:'Dark mode'});await expect(toggle).not.toBeChecked();
  await expect(toggle).toHaveText('');await expect(toggle.locator('.theme-thumb svg')).toHaveCount(1);
  await toggle.focus();expect(await toggle.evaluate(e=>getComputedStyle(e).outlineStyle)).toBe('solid');
  await page.keyboard.press('Enter');await expect(page.locator('html')).toHaveAttribute('data-theme','dark');
  await expect(toggle).toBeChecked();
  await expect(page.locator('html')).not.toHaveAttribute('data-theme-transition');
  expect(await toggle.locator('.theme-thumb').evaluate(e=>getComputedStyle(e).transitionDuration)).toBe('0s');
  expect(await page.locator('html').evaluate(e=>getComputedStyle(e).backgroundColor)).toBe('rgb(0, 0, 0)');
  expect(await page.locator('.app-header').evaluate(e=>getComputedStyle(e).backgroundColor)).toBe('rgb(0, 0, 0)');
  await page.reload();await expect(page.getByRole('switch',{name:'Dark mode'})).toBeChecked();
  await page.locator('.app-header').screenshot({path:'../.impeccable/review/theme-switch-dark.png'});
  await page.emulateMedia({colorScheme:'dark'});await page.emulateMedia({colorScheme:'light'});
  await expect(page.locator('html')).toHaveAttribute('data-theme','dark');
  expect(await page.locator('.theme-toggle').evaluate(e=>getComputedStyle(e).transitionDuration)).toBe('0s');
  await page.getByRole('switch',{name:'Dark mode'}).focus();await page.keyboard.press('Space');
  await expect(page.getByRole('switch',{name:'Dark mode'})).not.toBeChecked();
  await expect(page.locator('html')).toHaveAttribute('data-theme','light');
  await page.locator('.app-header').screenshot({path:'../.impeccable/review/theme-switch-light.png'});
  expect(errors).toEqual([]);
});

test('theme reveal animates from the switch, accepts interruption and falls back without view transitions',async({page})=>{
  const errors:string[]=[];page.on('pageerror',error=>errors.push(error.message));
  await page.emulateMedia({colorScheme:'light',reducedMotion:'no-preference'});await page.goto('/');
  const toggle=page.getByRole('switch',{name:'Dark mode'});
  await toggle.click();await expect(toggle).toBeChecked();
  await page.waitForFunction(()=>document.getAnimations().some(a=>a instanceof CSSAnimation&&a.animationName==='theme-reveal'));
  await page.evaluate(()=>document.getAnimations().forEach(a=>{a.pause();a.currentTime=400;}));
  expect(await page.locator('html').evaluate(e=>getComputedStyle(e,'::view-transition-new(root)').clipPath)).toContain('circle(');
  await page.screenshot({path:'../.impeccable/review/telegram-theme-reveal.png'});
  await page.evaluate(()=>document.getAnimations().forEach(a=>a.play()));
  await expect(page.locator('html')).not.toHaveAttribute('data-theme-transition');
  await toggle.click();await expect(toggle).not.toBeChecked();
  await toggle.click();await expect(toggle).toBeChecked();
  await expect(page.locator('html')).not.toHaveAttribute('data-theme-transition');
  expect(await page.evaluate(()=>localStorage.getItem('infra-theme'))).toBe('dark');
  await page.evaluate(()=>Object.defineProperty(document,'startViewTransition',{value:undefined,configurable:true}));
  await toggle.click();await expect(toggle).not.toBeChecked();
  await expect(page.locator('html')).toHaveAttribute('data-theme','light');
  await expect(page.locator('html')).not.toHaveAttribute('data-theme-transition');
  expect(await toggle.locator('.theme-thumb').evaluate(e=>getComputedStyle(e).transitionDuration)).toBe('0.24s');
  expect(errors).toEqual([]);
});

test('evidence-first review shows synthetic data and the full recommendation',async({page})=>{
  await page.goto('/');
  await expect(page.getByRole('heading',{name:'Findings',exact:true})).toBeVisible();
  await expect(page.getByText('Demo data',{exact:true})).toBeVisible();
  await expect(page.getByRole('table',{name:'Measured signals'})).toBeVisible();await page.screenshot({path:'../.impeccable/review/desktop.png',fullPage:true,animations:'disabled'});await page.getByRole('button',{name:/Supported changes/}).click();
  await expect(page.getByRole('heading',{name:'Supported recommendation'}).first()).toBeVisible();
  await expect(page.getByText('Evaluate m7i.large → m7i.xlarge',{exact:true})).toBeVisible();
  await expect(page.getByRole('heading',{name:'Before and after applying'})).toBeVisible();
  await expect(page.getByRole('img',{name:/CPU utilization over the analysis window/})).toBeVisible();
});
test('missing evidence cannot show a specific upgrade',async({page})=>{
  await page.goto('/');await page.getByRole('button',{name:/Missing evidence/}).click();
  await expect(page.getByRole('heading',{name:'Why sizing is withheld'})).toBeVisible();
  await expect(page.getByText('Missing slo_latency evidence',{exact:true})).toBeVisible();
  await expect(page.getByRole('heading',{name:'Supported recommendation'})).toHaveCount(0);
});
test('resources, source details and report archive are usable',async({page})=>{
  await page.goto('/');await page.getByRole('button',{name:'Inspect resource'}).click();
  await expect(page.getByRole('heading',{name:'Configuration and limits'})).toBeVisible();
  await page.getByText('Source, query and recurring patterns',{exact:true}).click();
  await expect(page.getByRole('heading',{name:'Hourly means (UTC)'})).toBeVisible();
  await page.getByRole('button',{name:'Reports',exact:true}).click();
  await expect(page.getByRole('table')).toBeVisible();await page.getByRole('button',{name:'Open report'}).first().click();
  await expect(page.getByRole('heading',{name:'Findings',exact:true})).toBeVisible();
});
test('manual analysis persists a completed job and report',async({page,request})=>{
  await page.goto('/');await page.getByRole('button',{name:'Run analysis',exact:true}).click();
  await expect(page.getByRole('button',{name:'Run analysis',exact:true})).toBeEnabled({timeout:15000});
  const jobs=await (await request.get('/api/v1/jobs')).json();
  expect(jobs[0].status).toBe('completed');expect(jobs[0].report_id).toBeTruthy();
  await page.getByRole('button',{name:'Reports',exact:true}).click();
  await expect(page.locator('tbody tr')).toHaveCount(2);
});
test('invalid configuration is rejected without losing saved settings',async({page,request})=>{
  await page.goto('/');await page.getByRole('button',{name:'Settings',exact:true}).click();
  await page.getByRole('button',{name:'Analysis policy',exact:true}).click();await page.getByLabel('Required coverage (0–1)').fill('0.1');await page.getByRole('button',{name:'Save settings'}).click();
  await expect(page.getByRole('alert')).toContainText('Coverage must be 0.5–1');
  const config=await (await request.get('/api/v1/config')).json();expect(config.analysis.minimum_coverage).toBe(0.95);
});
test('mobile layout stays within the viewport and supports review',async({page})=>{
  await page.setViewportSize({width:390,height:844});await page.goto('/');
  await expect(page.getByRole('heading',{name:'Findings',exact:true})).toBeVisible();
  await expect(page.getByRole('table',{name:'Measured signals'})).toBeVisible();await page.screenshot({path:'../.impeccable/review/mobile.png',fullPage:true,animations:'disabled'});expect(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth)).toBeTruthy();
  await page.getByRole('button',{name:/Missing evidence/}).click();
  await expect(page.getByRole('heading',{name:'Why sizing is withheld'})).toBeVisible();
});

test('keyboard navigation and accessibility preferences preserve the redesigned workflows',async({page})=>{
  await page.emulateMedia({reducedMotion:'reduce',contrast:'more'});
  await page.goto('/');
  await page.getByRole('button',{name:'Resources',exact:true}).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading',{name:'Resources',exact:true})).toBeVisible();
  await expect(page.getByRole('button',{name:'Resources',exact:true})).toHaveAttribute('aria-current','page');
  await page.getByRole('searchbox',{name:'Search resources'}).fill('payments');
  await expect(page.getByRole('heading',{name:'payments-api',exact:true}).first()).toBeVisible();
  expect(await page.locator('.app-header').evaluate(el=>getComputedStyle(el).backdropFilter)).toBe('none');
  expect(await page.locator('.primary').first().evaluate(el=>getComputedStyle(el).transitionDuration)).toBe('0s');
  await page.emulateMedia({reducedMotion:'no-preference',contrast:'no-preference'});
  for (const screen of ['Resources','Reports','Settings']) {
    await page.getByRole('button',{name:screen,exact:true}).click();
    if (screen==='Settings') await expect(page.getByRole('heading',{name:'AWS monitoring'})).toBeVisible();
    await page.screenshot({path:`../.impeccable/review/${screen.toLowerCase()}.png`,fullPage:true,animations:'disabled'});
  }
});

test('structured onboarding validates and persists resources without per-node source edits',async({page,request})=>{
  await page.goto('/');await page.getByRole('button',{name:'Settings',exact:true}).click();
  await page.getByRole('button',{name:'Resource connections',exact:true}).click();
  await page.getByRole('button',{name:'Add resource',exact:true}).click();
  await page.getByLabel('Resource ID or ARN').fill('i-ui-test-only');
  await page.getByLabel('Display name').fill('Registered test resource');
  await page.getByLabel('AWS account ID').fill('123456789012');
  await page.getByLabel('Resource type',{exact:true}).fill('t3.micro');
  await page.getByLabel('Collector address (optional)').fill('user:secret@host:9108');
  await page.getByRole('button',{name:'Register and analyze'}).click();
  await expect(page.getByRole('alert')).toContainText('Collector target must be host:port');
  await page.getByLabel('Collector address (optional)').fill('test-node.invalid:9108');
  await page.getByRole('button',{name:'Register and analyze'}).click();
  await expect(page.getByRole('status').filter({hasText:'Resource registered'})).toContainText('Resource registered');
  const config=await (await request.get('/api/v1/config')).json();
  expect(config.resources.filter((r:{id:string})=>r.id==='i-ui-test-only')).toHaveLength(1);
  const targets=await (await request.get('/api/v1/collector-targets')).json();
  expect(targets[0].targets).toEqual(['test-node.invalid:9108']);
  expect(targets[0].labels.resource_id).toBeUndefined();
  expect((await request.get('/prometheus/targets')).status()).toBe(401);
  await expect(page.getByRole('button',{name:'Add resource',exact:true})).toBeEnabled({timeout:15000});
  const duplicate=await request.post('/api/v1/onboarding',{data:{resource:config.resources.find((r:{id:string})=>r.id==='i-ui-test-only')}});
  expect(duplicate.status()).toBe(409);
});

test('signal comparison selects the corresponding chart and controls retain touch targets',async({page})=>{
  await page.goto('/');
  const signals=page.getByRole('table',{name:'Measured signals'});await expect(signals).toBeVisible();
  await signals.getByRole('button',{name:'Memory utilization',exact:true}).click();
  await expect(page.getByRole('combobox',{name:'Metric',exact:true})).toHaveValue('memory_utilization');
  const metric=page.getByRole('combobox',{name:'Metric',exact:true});
  const normalBorder=await metric.evaluate(el=>getComputedStyle(el).borderColor);
  await metric.click();await page.keyboard.press('Escape');
  // Escape closes the native menu; another pointer press verifies actual click styling.
  await metric.click();
  expect(await metric.evaluate(el=>getComputedStyle(el).outlineStyle)).toBe('none');
  expect(await metric.evaluate(el=>getComputedStyle(el).borderColor)).toBe(normalBorder);
  await page.keyboard.press('Escape');await page.keyboard.press('Tab');await page.keyboard.press('Shift+Tab');
  await expect(metric).toBeFocused();
  expect(await metric.evaluate(el=>{const s=getComputedStyle(el);return [s.outlineWidth,s.outlineOffset,s.borderColor===s.outlineColor];})).toEqual(['2px','-1px',true]);
  await expect(metric.getByRole('option',{name:'CPU utilization',exact:true})).toHaveCount(1);
  await expect(page.getByRole('img',{name:/Memory utilization over/})).toBeVisible();
  expect(await page.getByRole('button',{name:'Run analysis',exact:true}).evaluate(el=>el.getBoundingClientRect().height)).toBeGreaterThanOrEqual(44);
  const action=page.getByRole('button',{name:'Export report',exact:true});
  await action.hover();await page.mouse.down();
  expect(await action.evaluate(el=>getComputedStyle(el).transform)).toBe('none');
  await page.mouse.move(0,0);await page.mouse.up();
  await expect.poll(()=>action.evaluate(el=>getComputedStyle(el).transform)).toBe('none');
  await page.emulateMedia({reducedMotion:'reduce'});
  await action.hover();await page.mouse.down();
  expect(await action.evaluate(el=>getComputedStyle(el).transform)).toBe('none');
  await page.mouse.move(0,0);await page.mouse.up();
});

test('bulk onboarding is atomic and exposes connection status and safe node setup',async({page,request})=>{
  const resource=(id:string,target:string)=>({id,name:id,service:'EC2',account:'123456789012',region:'us-east-1',kind:'t3.micro',properties:{collector_target:target}});
  const first=resource('i-bulk-one','bulk-one.invalid:9108'),second=resource('i-bulk-two','bulk-two.invalid:9109');
  const invalid=await request.post('/api/v1/onboarding',{data:{resources:[first,{...second,account:'invalid'}]}});
  expect(invalid.status()).toBe(422);
  let config=await (await request.get('/api/v1/config')).json();expect(config.resources.some((r:{id:string})=>r.id===first.id)).toBeFalsy();
  await page.goto('/');await page.getByRole('button',{name:'Settings',exact:true}).click();
  await page.getByRole('button',{name:'Resource connections',exact:true}).click();
  await page.getByRole('button',{name:'Import resources',exact:true}).click();
  await page.getByLabel('Resource inventory JSON').fill(JSON.stringify([first,second]));
  await page.getByRole('button',{name:'Import and analyze',exact:true}).click();
  await expect(page.getByRole('status').filter({hasText:'2 resources registered'})).toBeVisible();
  await expect(page.getByRole('table',{name:'Resource connections'})).toContainText('i-bulk-two');
  const status=await (await request.get('/api/v1/onboarding/status')).json();
  expect(status.pending_analysis).toBe(true);expect(status.resources.find((r:{resource:{id:string}})=>r.resource.id===second.id).scrape_status).toBe('unverified');
  config=await (await request.get('/api/v1/config')).json();expect(config.resources.filter((r:{id:string})=>[first.id,second.id].includes(r.id))).toHaveLength(2);
  const duplicate=await request.post('/api/v1/onboarding',{data:{resources:[first,resource('i-not-saved','not-saved.invalid:9108')]}});expect(duplicate.status()).toBe(409);
  config=await (await request.get('/api/v1/config')).json();expect(config.resources.some((r:{id:string})=>r.id==='i-not-saved')).toBeFalsy();
  const key=encodeURIComponent(`${second.account}:${second.region}:${second.service}:${second.id}`);
  const setup=await (await request.get(`/api/v1/collector-setup/${key}`)).json();
  expect(setup.script).toContain("--bind '0.0.0.0:9109'");expect(setup.script).toContain("--resource-id 'i-bulk-two'");expect(setup.script).toContain('MemoryMax=64M');expect(spawnSync('bash',['-n'],{input:setup.script}).status).toBe(0);
  const downloadPromise=page.waitForEvent('download');await page.getByRole('row').filter({hasText:'i-bulk-two'}).getByRole('button',{name:'Node setup'}).click();expect((await downloadPromise).suggestedFilename()).toBe('node-setup.sh');
  await page.setViewportSize({width:390,height:844});expect(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth)).toBeTruthy();await page.screenshot({path:'../.impeccable/review/onboarding-mobile.png',fullPage:true,animations:'disabled'});
});


test('additional account setup offers role template and reports unverified access honestly in demo',async({page,request})=>{
  await page.goto('/');await page.getByRole('button',{name:'Settings',exact:true}).click();
  await page.getByRole('button',{name:'AWS accounts',exact:true}).click();
  await expect(page.getByRole('heading',{name:'Connect AWS account'})).toBeVisible();
  await page.getByRole('radio',{name:'Another AWS account'}).check();
  await page.getByLabel('Target role ARN').fill('arn:aws:iam::123456789012:role/InfraReadOnly');
const external=await page.getByLabel('Connection external ID').inputValue();
  expect(external.length).toBeGreaterThanOrEqual(16);
  const downloadPromise=page.waitForEvent('download');await page.getByRole('button',{name:'Download read-only role template'}).click();expect((await downloadPromise).suggestedFilename()).toBe('infra-account-role.json');
  await page.getByRole('button',{name:'Check connection',exact:true}).click();
  await expect(page.getByRole('region',{name:'Connection checks'})).toContainText('Not verified');
  await page.getByRole('button',{name:'Connect and discover',exact:true}).click();
  await expect(page.getByRole('region',{name:'Connection checks'})).toContainText('Demo data cannot verify AWS access');
  const config=await (await request.get('/api/v1/config')).json();expect(config.accounts.some((a:{role_arn:string|null})=>a.role_arn==='arn:aws:iam::123456789012:role/InfraReadOnly')).toBeFalsy();
  await page.setViewportSize({width:390,height:844});expect(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth)).toBeTruthy();await page.screenshot({path:'../.impeccable/review/account-setup-mobile.png',fullPage:true,animations:'disabled'});
});


test('monitoring destination and credential source cannot be changed through onboarding or configuration',async({request,page})=>{
  const config=await (await request.get('/api/v1/config')).json();
  for(const override of [{prometheus_url:'http://169.254.169.254'},{prometheus_token_env:'AWS_SECRET_ACCESS_KEY'}]) {
    const denied=await request.put('/api/v1/config',{data:{...config,...override}});
    expect(denied.status()).toBe(422);expect((await denied.json()).error).toContain('deployment-managed');
  }
  const connection=await request.post('/api/v1/connections/check',{data:{account:{name:'Unsafe endpoint',role_arn:null,external_id:null},regions:['us-east-1'],prometheus_url:'http://169.254.169.254'}});
  expect(connection.status()).toBe(422);expect((await connection.json()).error).toContain('deployment-managed');
  const current=await (await request.get('/api/v1/config')).json();
  expect(current.prometheus_url).toBe(config.prometheus_url);expect(current.prometheus_token_env).toBe(config.prometheus_token_env);
  await page.goto('/');await page.getByRole('button',{name:'Settings',exact:true}).click();
  await page.getByRole('button',{name:'AWS accounts',exact:true}).click();
  await page.getByText('Monitoring connection',{exact:true}).click();
  await expect(page.getByRole('textbox',{name:'Monitoring Prometheus URL',exact:true})).toHaveAttribute('readonly','');
});

test('guided deployment downloads reviewable AWS packages and keeps checks separate from permission approval',async({page,request})=>{
  await page.emulateMedia({colorScheme:'light'});
  await page.goto('/');await page.getByRole('button',{name:'Settings',exact:true}).click();
  await expect(page.getByRole('heading',{name:'AWS monitoring'})).toBeVisible();
  await expect(page.getByLabel('Target role ARN')).not.toBeVisible();
  await page.getByRole('button',{name:'Verify deployment',exact:true}).click();
  await expect(page.getByRole('region',{name:'Deployment checks'})).toContainText('Not verified');
  await page.getByText('Deploy an AWS environment',{exact:true}).click();
  await page.getByLabel('Deployment regions').fill('us-east-1, eu-west-1');
  await page.getByLabel('EC2 tag key',{exact:true}).fill('Observability');
  await page.getByLabel('EC2 tag value',{exact:true}).fill('approved');
  for(const service of ['EKS','ECS','EBS','S3','EFS']) await page.getByRole('group',{name:'Services to analyze'}).getByRole('checkbox',{name:service,exact:true}).uncheck();
  const environmentDownload=page.waitForEvent('download');
  await page.getByRole('button',{name:'Download environment template',exact:true}).click();
  const file=await environmentDownload;expect(file.suggestedFilename()).toBe('customer-environment.json');
  const template=JSON.parse(readFileSync((await file.path())!, 'utf8'));
  expect(template.Parameters.DiscoveryRegions.Default).toBe('us-east-1,eu-west-1');
  expect(template.Parameters.DiscoveryServices.Default).toBe('EC2,RDS');
  expect(template.Parameters.CollectorTagKey.Default).toBe('Observability');
  expect(template.Resources.Application.Properties.MetadataOptions.HttpTokens).toBe('required');
  await page.getByRole('button',{name:'Add EC2 measurements',exact:true}).click();
  const collectorDownload=page.waitForEvent('download');
  await page.getByRole('button',{name:'Download collector template',exact:true}).click();
  const collectorFile=await collectorDownload;const collector=JSON.parse(readFileSync((await collectorFile.path())!,'utf8'));
  expect(collector.Parameters.CollectorTagValue.Default).toBe('approved');
  expect(collector.Parameters.EnableInstallation.Default).toBe('false');
  await page.getByRole('button',{name:'Approve in AWS',exact:true}).click();
  await expect(page.getByRole('link',{name:'Open AWS CloudFormation'})).toHaveAttribute('href',/console\.aws\.amazon\.com\/cloudformation\/home\?region=us-east-1/);
  const config=await (await request.get('/api/v1/config')).json();expect(config.discovery.ec2_tag_key).toBeNull();
  await page.getByRole('button',{name:'Prepare deployment',exact:true}).click();
  await page.evaluate(()=>window.scrollTo(0,0));
  await page.screenshot({path:'../.impeccable/review/deployment-desktop.png',fullPage:true,animations:'disabled'});
  await page.setViewportSize({width:390,height:844});
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBeTruthy();
  expect(await page.getByRole('button',{name:'Download environment template',exact:true}).evaluate(el=>el.getBoundingClientRect().height)).toBeGreaterThanOrEqual(44);
  await page.evaluate(()=>window.scrollTo(0,0));
  await page.screenshot({path:'../.impeccable/review/deployment-mobile.png',fullPage:true,animations:'disabled'});
  await page.getByRole('switch',{name:'Dark mode',exact:true}).click();
  await expect(page.getByRole('switch',{name:'Dark mode'})).toBeChecked();
  await expect(page.locator('html')).not.toHaveAttribute('data-theme-transition');
  await page.screenshot({path:'../.impeccable/review/deployment-mobile-dark.png',fullPage:true,animations:'disabled'});
  await page.getByLabel('Deployment regions').fill('not-a-region');
  await page.getByRole('button',{name:'Download environment template',exact:true}).click();
  await expect(page.getByRole('alert')).toContainText('distinct AWS regions');
});

test('Airtable design tokens and focused settings preserve drafts',async({page})=>{
  await page.goto('/');
  await expect(page.getByRole('heading',{name:'Findings',exact:true})).toBeVisible();
  await expect(page.getByRole('table',{name:'Measured signals'})).toBeVisible();
  await expect(page.locator('.lucide,[class*="skeleton"]')).toHaveCount(0);
  for(const theme of ['light','dark']) {
    if(theme==='dark') {
      await page.getByRole('switch',{name:'Dark mode'}).click();
      await expect(page.getByRole('switch',{name:'Dark mode'})).toBeChecked();
      await expect(page.locator('html')).not.toHaveAttribute('data-theme-transition');
    }
    const style=await page.locator('.detail-panel').evaluate(el=>{const s=getComputedStyle(el);return {radius:s.borderRadius,shadow:s.boxShadow,background:s.backgroundColor};});
    expect(style.radius).toBe('12px');expect(style.shadow).toBe('none');expect(style.background).toBe(theme==='light'?'rgb(255, 255, 255)':'rgb(17, 17, 17)');
    expect(await page.locator('.app-header').evaluate(el=>getComputedStyle(el).backdropFilter)).toBe('none');
    expect(await page.locator('.primary').first().evaluate(el=>getComputedStyle(el).transitionDuration)).toBe('0s');
    if(theme==='dark')await page.screenshot({path:'../.impeccable/review/airtable-findings-dark.png',fullPage:true,animations:'disabled'});
  }
  await page.getByRole('button',{name:'Settings',exact:true}).click();
  await expect(page.getByRole('button',{name:'AWS monitoring',exact:true})).toHaveAttribute('aria-pressed','true');
  await expect(page.getByRole('button',{name:'Add resource',exact:true})).not.toBeVisible();
  await page.getByRole('button',{name:'Resource connections',exact:true}).click();
  await page.getByRole('button',{name:'Add resource',exact:true}).click();
  await page.getByLabel('Display name').fill('Unsaved resource draft');
  await page.getByRole('button',{name:'AWS monitoring',exact:true}).click();
  await page.getByText('Deploy an AWS environment',{exact:true}).click();
  await page.getByLabel('Deployment regions').fill('eu-west-1');
  await page.getByRole('button',{name:'Continue',exact:true}).click();
  await expect(page.getByRole('link',{name:'Open AWS CloudFormation'})).toBeVisible();
  await expect(page.getByLabel('Deployment regions')).not.toBeVisible();
  await page.getByRole('button',{name:'Back',exact:true}).click();
  await expect(page.getByLabel('Deployment regions')).toHaveValue('eu-west-1');
  await page.getByRole('button',{name:'Resource connections',exact:true}).click();
  await expect(page.getByLabel('Display name')).toHaveValue('Unsaved resource draft');
  await page.setViewportSize({width:390,height:844});
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBeTruthy();
});

test('Airtable mobile navigation uses a keyboard-accessible sheet and human-readable sizing',async({page})=>{
  await page.goto('/');
  await expect(page.getByRole('heading',{name:'Findings',exact:true})).toBeVisible();
  const primary=page.getByRole('button',{name:'Run analysis',exact:true});
  expect(await primary.evaluate(el=>{const s=getComputedStyle(el);return [s.backgroundColor,s.borderRadius,s.fontSize];})).toEqual(['rgb(24, 29, 38)','12px','16px']);
  const title=page.getByRole('heading',{name:'Findings',exact:true});
  expect(await title.evaluate(el=>{const s=getComputedStyle(el);return [s.fontSize,s.fontWeight];})).toEqual(['40px','400']);
  await expect(page.locator('.change-grid')).toContainText('8.0 GiB');
  await expect(page.locator('.change-grid')).toContainText('16.0 GiB');
  await expect(page.locator('.change-grid')).not.toContainText('8589934592');
  await page.setViewportSize({width:390,height:844});
  const menu=page.getByRole('button',{name:'Menu',exact:true});
  await menu.focus();await page.keyboard.press('Enter');
  const sheet=page.getByRole('dialog',{name:'Navigation'});
  await expect(sheet).toBeVisible();
  for(const name of ['Findings','Resources','Reports','Settings'])await expect(sheet.getByRole('button',{name,exact:true})).toBeVisible();
  await sheet.getByRole('button',{name:'Settings',exact:true}).click();
  await expect(sheet).not.toBeVisible();
  await expect(page.getByRole('heading',{name:'AWS monitoring',exact:true})).toBeVisible();
  await menu.click();await page.keyboard.press('Escape');
  await expect(sheet).not.toBeVisible();await expect(menu).toBeFocused();
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBeTruthy();
  await page.screenshot({path:'../.impeccable/review/airtable-settings-mobile.png',fullPage:true,animations:'disabled'});
});
