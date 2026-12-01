import type { AuthConfig } from './types';

let accessToken:string|null=null;
export async function api<T>(path:string, options:RequestInit={}):Promise<T> {
  const headers=new Headers(options.headers);
  if (accessToken) headers.set('Authorization',`Bearer ${accessToken}`);
  if (options.body) headers.set('Content-Type','application/json');
  const response=await fetch(`/api/v1${path}`,{...options,headers});
  if (!response.ok) {
    const body=await response.json().catch(()=>({error:`Request failed (${response.status})`}));
    if (response.status===401) {accessToken=null;window.dispatchEvent(new Event('infra:unauthorized'));}
    throw new Error(body.error??`Request failed (${response.status})`);
  }
  return response.json() as Promise<T>;
}
function base64url(bytes:Uint8Array):string {
  return btoa(String.fromCharCode(...bytes)).replaceAll('+','-').replaceAll('/','_').replaceAll('=','');
}
export async function signIn(config:AuthConfig):Promise<void> {
  const verifier=base64url(crypto.getRandomValues(new Uint8Array(48)));
  const state=base64url(crypto.getRandomValues(new Uint8Array(24)));
  const challenge=base64url(new Uint8Array(await crypto.subtle.digest('SHA-256',new TextEncoder().encode(verifier))));
  sessionStorage.setItem('infra.oauth',JSON.stringify({verifier,state,created:Date.now()}));
  const url=new URL('/oauth2/authorize',config.domain);
  url.search=new URLSearchParams({response_type:'code',client_id:config.client_id,redirect_uri:config.redirect_uri,scope:`openid ${config.scope}`,state,code_challenge:challenge,code_challenge_method:'S256'}).toString();
  location.assign(url);
}
export async function finishSignIn(config:AuthConfig):Promise<boolean> {
  const params=new URLSearchParams(location.search);
  if (params.has('error')) {sessionStorage.removeItem('infra.oauth');history.replaceState({},'',location.pathname);throw new Error(params.get('error_description')??'Sign-in was declined');}
  const code=params.get('code');
  if (!code) return false;
  const raw=sessionStorage.getItem('infra.oauth');sessionStorage.removeItem('infra.oauth');
  history.replaceState({},'',location.pathname);
  if (!raw) throw new Error('Sign-in session expired. Start sign-in again.');
  const saved=JSON.parse(raw) as {state:string;verifier:string;created:number};
  if (saved.state!==params.get('state') || Date.now()-saved.created>10*60*1000) throw new Error('Sign-in state could not be verified. Start sign-in again.');
  const response=await fetch(new URL('/oauth2/token',config.domain),{method:'POST',headers:{'Content-Type':'application/x-www-form-urlencoded'},body:new URLSearchParams({grant_type:'authorization_code',client_id:config.client_id,redirect_uri:config.redirect_uri,code,code_verifier:saved.verifier})});
  if (!response.ok) throw new Error('Cognito could not complete sign-in. Start sign-in again.');
  const tokens=await response.json() as {access_token?:string;expires_in?:number};
  if (!tokens.access_token) throw new Error('Cognito returned no access token.');
  // Tokens stay in memory, never persistent browser storage. A reload requires sign-in.
  accessToken=tokens.access_token;return true;
}
export function signOut(config:AuthConfig):void {
  accessToken=null;
  const url=new URL('/logout',config.domain);url.search=new URLSearchParams({client_id:config.client_id,logout_uri:config.redirect_uri}).toString();location.assign(url);
}
