import { test, expect } from '@playwright/test';

test('live endpoint stays within inventory and labels synthetic data without collecting it',async({request})=>{
  const report=await (await request.get('/api/v1/reports/latest')).json();
  const resource=report.resources[0].resource;
  const key=[resource.account,resource.region,resource.service,resource.id].join(':');
  const current=await request.get(`/api/v1/resources/${encodeURIComponent(key)}/live`);
  expect(current.status()).toBe(200);
  expect(current.headers()['cache-control']).toBe('no-store');
  const data=await current.json();
  expect(data.source_status).toBe('demo');expect(data.metrics).toEqual([]);
  expect((await request.get('/api/v1/resources/unknown-resource/live')).status()).toBe(404);
});

test('current measurements poll independently, flag interruptions and pause outside the current view',async({page})=>{
  await page.clock.install();
  let calls=0,disconnected=false;
  await page.route('**/api/v1/reports/**',async route=>{
    const response=await route.fetch(),body=await response.json();
    if('synthetic' in body)body.synthetic=false;
    await route.fulfill({response,json:body});
  });
  await page.route('**/api/v1/resources/*/live',async route=>{
    calls++;
    const key=decodeURIComponent(new URL(route.request().url()).pathname.split('/').at(-2)!);
    const now=Math.floor(Date.now()/1000),value=calls===1?.2:.6;
    await route.fulfill({json:{resource_key:key,checked_at:now,refresh_seconds:15,window_seconds:900,
      stale_after_seconds:90,source_status:disconnected?'disconnected':'receiving',last_sample:now,last_scrape:null,
      metrics:[{signal:'cpu_utilization',unit:'ratio',query:'mapped current CPU',value,status:disconnected?'stale':'current',
        points:[{timestamp:now-60,value:.1},{timestamp:now,value}],error:null}],notes:['CPU uses its configured rate window.']}});
  });
  await page.goto('/');
  const live=page.getByRole('region',{name:'Current measurements',exact:true});
  await expect(live.getByText('Receiving',{exact:true})).toBeVisible();
  await expect(live.getByText('20.0%',{exact:true})).toBeVisible();
  await page.clock.fastForward(15000);
  await expect(live.getByText('60.0%',{exact:true})).toBeVisible();
  expect(calls).toBeGreaterThanOrEqual(2);
  const path=await live.locator('.series-line').getAttribute('d');
  expect(path?.match(/M/g)?.length).toBe(2); // A missing interval never becomes a continuous line.
  disconnected=true;await page.clock.fastForward(15000);
  await expect(live.getByText('Disconnected',{exact:true})).toBeVisible();
  await expect(live).toContainText('last received measurements');
  await expect(live.getByText('Current',{exact:true})).toHaveCount(0);
  await page.evaluate(()=>Object.defineProperty(document,'visibilityState',{value:'hidden',configurable:true}));
  const hiddenCalls=calls;await page.clock.fastForward(30000);expect(calls).toBe(hiddenCalls);
  await page.evaluate(()=>{Object.defineProperty(document,'visibilityState',{value:'visible',configurable:true});document.dispatchEvent(new Event('visibilitychange'));});
  await expect.poll(()=>calls).toBeGreaterThan(hiddenCalls);
  await page.setViewportSize({width:390,height:844});
  await page.emulateMedia({reducedMotion:'reduce'});
  await page.getByRole('switch',{name:'Dark mode'}).click();
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBeTruthy();
  await page.getByRole('button',{name:'Menu',exact:true}).click();
  await page.getByRole('dialog').getByRole('button',{name:'Reports',exact:true}).click();
  await page.getByRole('button',{name:'Open report',exact:true}).first().click();
  await expect(live).toHaveCount(0);
  const archivedCalls=calls;await page.clock.fastForward(15000);expect(calls).toBe(archivedCalls);
});
