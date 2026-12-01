import { defineConfig, devices } from '@playwright/test';
const baseURL = `http://127.0.0.1:${process.env.INFRA_TEST_PORT ?? '8082'}`;
export default defineConfig({testDir:'./tests',fullyParallel:false,workers:1,timeout:30000,use:{baseURL,trace:'retain-on-failure'},webServer:{command:'node tests/server.mjs',url:`${baseURL}/healthz`,reuseExistingServer:false,timeout:30000},projects:[{name:'chromium',use:{...devices['Desktop Chrome']}}]});
