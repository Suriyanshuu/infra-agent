import assert from 'node:assert/strict';
import { chromium } from '@playwright/test';
const base = process.env.INFRA_LIVE_URL ?? 'http://127.0.0.1:8083';
assert.equal(new URL(base).hostname, '127.0.0.1', 'Live test runs on loopback only');
const expected = process.env.INFRA_TEST_INSTANCE;
assert.ok(expected, 'Supply the explicitly authorized instance ID');
const browser = await chromium.launch();
try {
  const page = await browser.newPage();
  await page.goto(base);
  await page.getByRole('heading', {name:'Findings', exact:true}).waitFor();
  assert.equal(await page.getByText('Live single-instance test', {exact:true}).count(), 0);
  const readiness = await (await page.request.get(`${base}/api/v1/onboarding/status`)).json();
  assert.equal(readiness.prometheus, 'connected');
  assert.equal(readiness.resources.length, 1);
  assert.equal(readiness.resources[0].resource.id, expected);
  const expectedScrape = process.env.INFRA_EXPECTED_SCRAPE_STATUS ?? 'up';
  assert.ok(['up','down'].includes(expectedScrape));
  assert.equal(readiness.resources[0].scrape_status, expectedScrape);
  const report = await (await page.request.get(`${base}/api/v1/reports/latest`)).json();
  assert.equal(report.synthetic, false);
  assert.equal(report.resources.length, 1);
  assert.equal(report.resources[0].resource.id, expected);
  assert.equal(report.issues.length, 0);
  assert.ok(report.resources[0].evidence.some(e => e.signal === 'cpu_utilization' && e.sample_count > 0));
  assert.ok(report.resources[0].evidence.some(e => e.signal === 'memory_utilization' && e.sample_count > 0));
  assert.ok(report.resources[0].evidence.some(e => e.signal === 'storage_utilization' && e.sample_count > 0));
  assert.ok(report.resources[0].findings.every(f => f.recommendation === null));
  const resource=report.resources[0].resource;
  const key=[resource.account,resource.region,resource.service,resource.id].join(':');
  const current=await (await page.request.get(`${base}/api/v1/resources/${encodeURIComponent(key)}/live`)).json();
  assert.equal(current.resource_key,key);
  const live=page.getByRole('region',{name:'Current measurements',exact:true});
  await live.waitFor();
  if(expectedScrape==='up'){
    assert.equal(current.source_status,'receiving');
    assert.ok(current.last_sample<=current.checked_at&&current.checked_at-current.last_sample<=90);
    for(const signal of ['cpu_utilization','memory_utilization','storage_utilization']){
      const metric=current.metrics.find(m=>m.signal===signal);
      assert.equal(metric?.status,'current');
      assert.ok(metric.value>=0&&metric.value<=1&&metric.points.length>0);
    }
    await live.getByText('Receiving',{exact:true}).waitFor();
    const before=await live.getByText(/^Last collector sample /).textContent();
    await page.waitForFunction(previous=>Array.from(document.querySelectorAll('.live-context span'))
      .some(element=>element.textContent?.startsWith('Last collector sample ')&&element.textContent!==previous),before,{timeout:45000});
    const after=await (await page.request.get(`${base}/api/v1/resources/${encodeURIComponent(key)}/live`)).json();
    assert.ok(after.last_sample>current.last_sample,'Collector samples must advance independently of reports');
    await page.getByRole('button',{name:'Resources',exact:true}).click();
    await page.getByRole('region',{name:'Current measurements',exact:true}).getByText('Receiving',{exact:true}).waitFor();
    await page.screenshot({path:'../.impeccable/review/live-metrics-desktop.png',fullPage:true,animations:'disabled'});
    await page.setViewportSize({width:390,height:844});
    await page.emulateMedia({reducedMotion:'reduce'});
    await page.getByRole('switch',{name:'Dark mode'}).click();
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'../.impeccable/review/live-metrics-mobile-dark.png',fullPage:true,animations:'disabled'});
    await page.setViewportSize({width:1280,height:720});
  }else{
    assert.notEqual(current.source_status,'receiving');
    assert.ok(current.metrics.every(metric=>metric.status!=='current'));
  }
  await page.getByRole('img', {name:/over the analysis window/}).waitFor();
  await page.getByRole('button', {name:'Settings', exact:true}).click();
  await page.getByRole('button', {name:'Resource connections', exact:true}).click();
  await page.getByRole('table', {name:'Resource connections'}).waitFor();
  await page.screenshot({path:'../.impeccable/review/live-instance.png', fullPage:true, animations:'disabled'});
  console.log(`Verified current CPU/memory/disk refresh and evidence for only ${expected}; insufficient history correctly withholds resizing; scrape status matches ${readiness.resources[0].scrape_status}.`);
} finally { await browser.close(); }
