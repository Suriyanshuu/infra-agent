import { test, expect } from '@playwright/test';
import type { Report, ResourceAnalysis } from '../src/types';

test('actual demo worker forecasts survive the API and resource console',async({page,request})=>{
  const latestResponse=await request.get('/api/v1/reports/latest');expect(latestResponse.ok()).toBeTruthy();
  const latest=await latestResponse.json() as Report;
  expect(latest.synthetic).toBeTruthy();
  const index=latest.resources.findIndex(analysis=>analysis.resource.service==='EC2');expect(index).toBeGreaterThanOrEqual(0);
  const detailResponse=await request.get(`/api/v1/reports/${encodeURIComponent(latest.id)}/resources/${index}`);expect(detailResponse.ok()).toBeTruthy();
  const detail=await detailResponse.json() as ResourceAnalysis;
  const cpu=detail.forecast?.forecasts.find(f=>f.signal==='cpu_utilization');
  expect(cpu?.status).toBe('supported');expect(cpu?.points).toHaveLength(168);
  expect(cpu?.validation?.horizon_days).toBe(7);expect(cpu?.validation?.folds).toBeGreaterThanOrEqual(2);
  expect(cpu?.points[0].timestamp).toBeGreaterThan(latest.created_at);
  await page.goto('/');await page.getByRole('button',{name:'Resources',exact:true}).click();
  await page.getByRole('searchbox',{name:'Search resources'}).fill(detail.resource.name);
  await page.locator('.finding-row').filter({has:page.getByRole('heading',{name:detail.resource.name,exact:true})}).click();
  const forecast=page.getByRole('region',{name:'Capacity forecast',exact:true});
  await expect(forecast.getByRole('img')).toBeVisible();
  expect((await forecast.locator('.forecast-predicted').getAttribute('d'))?.match(/[ML]/g)?.length).toBe(168);
  await page.setViewportSize({width:390,height:844});await page.getByRole('switch',{name:'Dark mode'}).click();
  await expect(page.locator('html')).not.toHaveAttribute('data-theme-transition');
  await expect(page.locator('html')).toHaveAttribute('data-theme','dark');
  await expect(forecast.getByLabel('Forecast display range')).toHaveValue('7');
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBeTruthy();
  const plot=forecast.getByRole('region',{name:'Forecast chart; scroll horizontally to inspect the timeline'});
  expect(await plot.evaluate(el=>el.scrollWidth>el.clientWidth)).toBeTruthy();
});

test('forecasts separate predictions, uncertainty and validation from archived measurements',async({page})=>{
  let mode:'supported'|'legacy'|'unavailable'='supported';
  await page.route('**/api/v1/reports/**',async route=>{
    const response=await route.fetch();const body=await response.json();
    const resources=body.resources??(body.resource?[body]:[]);
    for(const resource of resources){
      if(mode==='legacy'){delete resource.forecast;continue;}
      const end=resource.evidence?.[0]?.last??body.created_at??1700000000;
      resource.forecast={version:1,resource_key:'test',status:mode==='supported'?'supported':'unavailable',notes:mode==='unavailable'?['Forecast worker timed out; historical analysis is preserved.']:[],forecasts:mode==='unavailable'?[]:[
        {signal:'cpu_utilization',unit:'ratio',status:'supported',model:'seasonal_naive',model_version:'1',trained_until:end,horizon_days:7,interval_level:.95,sample_count:672,coverage:.98,validation:{mae:.02,baseline_mae:.02,relative_error:.05,interval_coverage:.94,underprediction_rate:.02,folds:3,horizon_days:7},points:Array.from({length:168},(_,i)=>({timestamp:end+(i+1)*3600,predicted:1.12,lower:1.02,upper:1.22})),blockers:[],notes:['Hourly maximum utilization.']},
        {signal:'memory_utilization',unit:'ratio',status:'rejected',model:'seasonal_naive',model_version:'1',trained_until:end,horizon_days:7,interval_level:.95,sample_count:672,coverage:.96,validation:{mae:.3,baseline_mae:.3,relative_error:.6,interval_coverage:.4,underprediction_rate:.5,folds:3,horizon_days:7},points:[],blockers:['Held-out forecast error exceeds policy.'],notes:[]}
      ]};
    }
    await route.fulfill({response,json:body});
  });
  await page.goto('/');
  const forecast=page.getByRole('region',{name:'Capacity forecast',exact:true});
  await expect(forecast.getByRole('img')).toBeVisible();
  await expect(forecast.getByText('Predicted demand',{exact:true})).toBeVisible();
  await expect(forecast.getByText('Current capacity: 100%',{exact:true})).toBeVisible();
  await forecast.getByLabel('Forecast display range').selectOption('3');
  await expect(forecast.getByRole('img')).toHaveAttribute('aria-label',/3-day forecast/);
  expect((await forecast.locator('.forecast-predicted').getAttribute('d'))?.match(/[ML]/g)?.length).toBe(72);
  const plot=forecast.getByRole('region',{name:'Forecast chart; scroll horizontally to inspect the timeline'});
  await plot.focus();expect(await plot.evaluate(el=>getComputedStyle(el).outlineStyle)).toBe('solid');
  await forecast.getByText('Held-out validation and limitations',{exact:true}).click();
  await expect(forecast).toContainText('Observed interval coverage');
  await expect(forecast).toContainText('94.0%');
  await expect(forecast).toContainText('Seasonal naive / 1');
  await expect(forecast).toContainText('Measurements above upper bound');
  await expect(forecast).toContainText('Baseline error');
  await expect(forecast.getByRole('img')).toHaveAttribute('aria-label',/Demand may exceed current capacity/);
  await page.evaluate(()=>scrollTo(0,0));
  await page.screenshot({path:'../.impeccable/review/forecast-desktop.png',fullPage:true});
  await page.setViewportSize({width:390,height:844});
  await page.getByRole('switch',{name:'Dark mode'}).click();
  await expect(page.locator('html')).not.toHaveAttribute('data-theme-transition');
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBeTruthy();
  await page.evaluate(()=>scrollTo(0,0));
  await page.screenshot({path:'../.impeccable/review/forecast-mobile-dark.png',fullPage:true});
  await forecast.getByLabel('Forecast signal').selectOption('memory_utilization');
  await expect(forecast).toContainText('Held-out forecast error exceeds policy.');
  await expect(forecast.getByRole('img')).toHaveCount(0);
  await page.setViewportSize({width:1440,height:900});
  mode='legacy';
  await page.getByRole('button',{name:'Reports',exact:true}).click();
  await page.getByRole('button',{name:'Open report',exact:true}).first().click();
  await expect(page.getByText('Historical report',{exact:false})).toBeVisible();
  await expect(page.getByRole('heading',{name:'Measurement evidence'})).toBeVisible();
  await expect(forecast).toHaveCount(0);
  mode='unavailable';await page.reload();
  await expect(forecast).toContainText('Forecast worker timed out');
  await expect(page.getByRole('heading',{name:'Measurement evidence'})).toBeVisible();
  await expect(forecast.getByRole('img')).toHaveCount(0);
});

test('forecast policy uses bounded numeric controls and no execution endpoints',async({page})=>{
  await page.goto('/');await page.getByRole('button',{name:'Settings',exact:true}).click();
  await page.getByRole('button',{name:'Analysis policy',exact:true}).click();
  await expect(page.getByLabel('Forecast future capacity demand')).toBeChecked();
  await expect(page.getByLabel('Forecast horizon (days)')).toHaveAttribute('max','21');
  await expect(page.getByLabel('Parallel forecast workers')).toHaveAttribute('max','8');
  await expect(page.getByLabel('Nominal prediction interval (0–1)')).toHaveValue('0.95');
  await expect(page.getByLabel(/Forecast worker (URL|path|executable)/)).toHaveCount(0);
});
