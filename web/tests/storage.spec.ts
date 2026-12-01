import {test,expect} from '@playwright/test';

test('filesystem evidence stays scoped to its mount and survives dark mobile layout',async({page})=>{
  await page.route('**/api/v1/reports/**',async route=>{
    const response=await route.fetch();const body=await response.json();
    for(const resource of body.resources??(body.resource?[body]:[])){
      if(resource.resource.service!=='EC2')continue;
      const evidence=resource.evidence.find((e:{signal:string})=>e.signal==='storage_utilization');
      resource.filesystems=[
        {mountpoint:'/data',filesystem_id:'abcd',capacity_bytes:100*1024**3,capacity_changed_at:null,evidence:{...evidence,latest_value:.92},forecast:null,minimum_capacity_bytes:150*1024**3,blockers:[]},
        {mountpoint:'/',filesystem_id:'ef12',capacity_bytes:20*1024**3,capacity_changed_at:body.created_at??evidence.last,evidence:{...evidence,latest_value:.35},forecast:null,minimum_capacity_bytes:null,blockers:['Capacity changed; pre-change history excluded']}
      ];
    }
    await route.fulfill({response,json:body});
  });
  await page.goto('/');await page.getByRole('button',{name:'Resources',exact:true}).click();
  await page.getByRole('searchbox',{name:'Search resources'}).fill('payments-api');
  await page.locator('.finding-row').filter({has:page.getByRole('heading',{name:'payments-api',exact:true})}).click();
  const filesystems=page.getByRole('region',{name:'Filesystem capacity',exact:true});
  await expect(filesystems.getByRole('table')).toContainText('/data');
  await expect(filesystems.getByRole('row').filter({has:page.getByRole('rowheader',{name:'/data',exact:true})})).toContainText('150.0 GiB');
  await expect(filesystems.getByRole('row').filter({has:page.getByRole('rowheader',{name:'/',exact:true})})).toContainText('Sizing withheld');
  await filesystems.getByText('/ · Measurements and forecast',{exact:true}).click();
  await expect(filesystems).toContainText('Capacity changed; pre-change history excluded');
  await page.setViewportSize({width:390,height:844});await page.emulateMedia({reducedMotion:'reduce'});
  await page.getByRole('switch',{name:'Dark mode'}).click();
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBeTruthy();
  await page.screenshot({path:'../.impeccable/review/filesystem-mobile-dark.png',fullPage:true});
});
