import { spawn } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
const root=resolve(import.meta.dirname,'../..');
const child=spawn(resolve(root,'target/debug/infra-server'),[],{cwd:root,env:{...process.env,INFRA_DEMO:'true',INFRA_DATA_DIR:mkdtempSync(resolve(tmpdir(),'infra-browser-tests-')),INFRA_BIND:`127.0.0.1:${process.env.INFRA_TEST_PORT ?? '8082'}`},stdio:'inherit'});
process.on('SIGTERM',()=>child.kill('SIGINT'));process.on('SIGINT',()=>child.kill('SIGINT'));
child.on('exit',code=>process.exit(code??0));
