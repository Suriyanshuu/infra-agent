import { useState } from 'react';
import type { Evidence, ForecastResult, SignalForecast } from './types';

const name=(signal:string)=>signal.replaceAll('_',' ').replace(/^./,c=>c.toUpperCase()).replace(/\bcpu\b/gi,'CPU');
const percent=(value:number|null|undefined)=>value==null||!Number.isFinite(value)?'Unavailable':`${(value*100).toFixed(1)}%`;
const when=(timestamp:number)=>new Date(timestamp*1000).toLocaleString(undefined,{month:'short',day:'numeric',hour:'2-digit',minute:'2-digit'});
function ForecastChart({forecast,evidence,days}:{forecast:SignalForecast;evidence:Evidence|undefined;days:number}) {
  const startsAt=forecast.points[0]?.timestamp??forecast.trained_until;
  const end=startsAt+(days*24-1)*3600;
  const future=forecast.points.filter(p=>p.timestamp>=startsAt&&p.timestamp<=end);
  if(!future.length)return null;
  const observed=evidence?.points.filter(p=>p.timestamp>=startsAt-86400&&p.timestamp<=forecast.trained_until)??[];
  const first=observed[0]?.timestamp??forecast.trained_until;
  const last=future[future.length-1].timestamp;
  const ceiling=Math.max(1,...future.map(p=>p.upper),...observed.map(p=>p.value))*1.1;
  const x=(timestamp:number)=>58+(timestamp-first)/(last-first||1)*550;
  const y=(value:number)=>180-value/ceiling*150;
  const line=(points:{timestamp:number;value:number}[])=>points.map((p,i)=>`${i?'L':'M'}${x(p.timestamp).toFixed(2)},${y(p.value).toFixed(2)}`).join(' ');
  const band=future.map((p,i)=>`${i?'L':'M'}${x(p.timestamp).toFixed(2)},${y(p.upper).toFixed(2)}`).concat([...future].reverse().map(p=>`L${x(p.timestamp).toFixed(2)},${y(p.lower).toFixed(2)}`)).join(' ')+' Z';
  return <div className="chart forecast-chart"><div className="chart-plot" tabIndex={0} role="region" aria-label="Forecast chart; scroll horizontally to inspect the timeline"><svg viewBox="0 0 640 225" role="img" aria-label={`${name(forecast.signal)}: observed measurements followed by a ${days}-day forecast with ${percent(forecast.interval_level)} nominal prediction interval. Demand may exceed current capacity.`}>
    {[0,.5,1].map(f=><g key={f}><line x1="58" x2="608" y1={y(ceiling*f)} y2={y(ceiling*f)} className="grid-line"/><text x="50" y={y(ceiling*f)+4} textAnchor="end">{percent(ceiling*f)}</text></g>)}
    <line x1="58" x2="608" y1={y(1)} y2={y(1)} className="threshold-line"/>
    <path d={band} className="forecast-band"/>{observed.length?<path d={line(observed)} className="forecast-observed"/>:null}
    <path d={line(future.map(p=>({timestamp:p.timestamp,value:p.predicted})))} className="forecast-predicted"/>
    <line x1={x(forecast.trained_until)} x2={x(forecast.trained_until)} y1="22" y2="185" className="forecast-boundary"/>
    <text x="58" y="210">{when(first)}</text><text x="608" y="210" textAnchor="end">{when(last)}</text>
  </svg></div><div className="chart-legend"><span className="forecast-legend-observed">Observed maximum envelope</span><span className="forecast-legend-predicted">Predicted demand</span><span>{percent(forecast.interval_level)} nominal interval</span><span className="chart-threshold">Current capacity: 100%</span></div><p className="chart-caption">First prediction {when(startsAt)}. The previous day of observations is shown for context. Observations are report chart summaries; model training uses the underlying measurements. Predictions above 100% indicate demand beyond current capacity.</p></div>;
}
export default function ForecastPanel({result,evidence}:{result:ForecastResult;evidence:Evidence[]}) {
  const [signal,setSignal]=useState('cpu_utilization'),[horizon,setHorizon]=useState<number|null>(null);
  const selected=result.forecasts.find(f=>f.signal===signal)??result.forecasts[0];
  const days=selected?Math.min(horizon??selected.horizon_days,selected.horizon_days):0;
  const choices=selected?[...new Set([1,3,7,selected.horizon_days].filter(day=>day<=selected.horizon_days))].sort((a,b)=>a-b):[];
  const status=selected?.status??result.status;
  return <section className="forecast-section" aria-label="Capacity forecast"><div className="section-heading"><h3>Capacity forecast</h3><span className={`badge ${status==='supported'?'supported':'info'}`}>{name(status)}</span></div>
    {selected?<><div className="forecast-controls"><label>Forecast signal<select value={selected.signal} onChange={e=>{setSignal(e.target.value);setHorizon(null);}}>{result.forecasts.map(f=><option key={f.signal} value={f.signal}>{name(f.signal)}</option>)}</select></label>{selected.points.length?<label>Forecast display range<select value={days} onChange={e=>setHorizon(Number(e.target.value))}>{choices.map(day=><option key={day} value={day}>{day} {day===1?'day':'days'}</option>)}</select></label>:null}</div>
    {selected.status==='supported'&&selected.points.length?<ForecastChart forecast={selected} evidence={evidence.find(e=>e.signal===selected.signal)} days={days}/>:<p className="forecast-unavailable">No validated prediction is available for this signal.</p>}
    {selected.blockers.length?<ul className="forecast-blockers">{selected.blockers.map((blocker,i)=><li key={i}>{blocker}</li>)}</ul>:null}
    <dl className="forecast-quality"><div><dt>Model / version</dt><dd>{selected.model&&selected.model!=='none'?`${name(selected.model)} / ${selected.model_version}`:'Unavailable'}</dd></div><div><dt>Training observations</dt><dd>{selected.sample_count.toLocaleString()}</dd></div><div><dt>Measured history coverage</dt><dd>{percent(selected.coverage)}</dd></div><div><dt>Evaluated horizon</dt><dd>{selected.validation?.horizon_days??selected.horizon_days} days</dd></div></dl>
    <details className="source-details"><summary>Held-out validation and limitations</summary>{selected.validation?<><dl className="forecast-quality"><div><dt>Mean absolute error</dt><dd>{selected.validation.mae==null?'Unavailable':`${(selected.validation.mae*100).toFixed(2)} percentage points`}</dd></div><div><dt>Baseline error</dt><dd>{selected.validation.baseline_mae==null?'Unavailable':`${(selected.validation.baseline_mae*100).toFixed(2)} percentage points`}</dd></div><div><dt>Relative forecast error</dt><dd>{percent(selected.validation.relative_error)}</dd></div><div><dt>Observed interval coverage</dt><dd>{percent(selected.validation.interval_coverage)}</dd></div><div><dt>Measurements above upper bound</dt><dd>{percent(selected.validation.underprediction_rate)}</dd></div><div><dt>Validation folds</dt><dd>{selected.validation.folds}</dd></div></dl><p>Nominal interval level is a model setting; observed interval coverage measures how often held-out measurements fell inside its bounds.</p></>:<p>Held-out validation is unavailable. Predictions are withheld.</p>}
    {selected.notes.length?<ul>{selected.notes.map((note,i)=><li key={i}>{note}</li>)}</ul>:null}</details></>:<p className="forecast-unavailable">Forecasting is unavailable for this report. Historical measurements remain available.</p>}
    {result.notes.length?<ul>{result.notes.map((note,i)=><li key={i}>{note}</li>)}</ul>:null}<p className="chart-caption">Forecasts estimate demand; they do not remove missing-evidence requirements or establish the cause of resource pressure.</p>
  </section>;
}
