// Executed by the dashboard host, never by the document. All navigations are
// indices into the frame that supplied the data. No service text is markup.
function factoryOverview(root, data) {
    const box = root.querySelector('.factory-overview');
    if (!box || !data) return;
    const d = data;
    for (const a of d.requests) { a.title ||= a.words || a.id; a.words ||= a.title; a.channel ||= 'Board'; }
    const s = root.overviewState?.key === d.key ? root.overviewState :
        (root.overviewState = {key:d.key, source:'all', view:'overview', query:'', page:0});
    const esc = text => String(text ?? '').replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;').replaceAll("'",'&#39;');
    const cap = (text,n=135) => esc(text?.length > n ? text.slice(0,n)+'…' : text);
    const button = (label, cmd, i='', style='link') => `<button class="${style}" data-cmd="${cmd}" data-id="${esc(i)}">${label}</button>`;
    const link = (label, slot, style='link') => Number.isSafeInteger(slot) ? `<a class="${style}${slot===d.lead?' ask-lead':''}" href="https://factory.canvas.invalid/${root.dataset.frame}/${slot}">${label}</a>` : '';
    const date = ms => new Date(ms).toLocaleDateString('en-GB',{day:'numeric', month:'short', year:'numeric'});
    const time = ms => ms ? `<time>${date(ms) === date(d.now) ? '' : date(ms)+' '}${new Date(ms).toLocaleTimeString('en-GB',{hour:'2-digit',minute:'2-digit'})}</time>` : '<time>Time unknown</time>';
    const sources = {all:'All',owner:'Asked by you',factory:'Found by the factory',imported:'Imported',unknown:'Unknown'};
    const origin = a => `<span class="origin ${esc(a?.origin)}">${({owner:'You',factory:'Factory',imported:'Imported'})[a?.origin] || 'Source unknown'}</span>`;
    const match = a => s.source === 'all' || (a?.origin || 'unknown') === s.source;
    const paths = ['M3 4h18v13H9l-5 4v-4H3z M7 9h10M7 13h6','M4 6h2m4 0h10M4 12h2m4 0h7M4 18h2m4 0h4','M2 12h5l3-8 4 16 3-8h5','M4 4h10l6 6v10H4zM14 4v6h6M8 14h8M8 17h5'];
    const keys = ['requests','priorities','runs','outputs'];
    const limit = key => Math.min(8,Math.max(1,d.limits?.[key] || 3));
    const head = (i,title,count,sub) => `<div class="head" data-section="${keys[i]}"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round" stroke-linecap="round"><path d="${paths[i]}"/></svg><h2>${esc(d.labels?.[keys[i]] || title)}</h2><span class="count">${count}</span><span class="push meta">${sub}</span></div>`;
    const state = a => `<span class="state ${esc(a.state.split(' ')[0].toLowerCase())}">${({'Working':'▶','Done':'✓','Not started':'○','Stopped':'Ⅱ','Waiting for you':'◇','Waiting':'◇','Aside':'Ⅱ','Canceled':'×'})[a.state] || '·'} ${esc(a.state)}</span>`;
    const quote = (a,n) => a.origin === 'owner' ? `“${cap(a.words,n)}”` : cap(a.words,n);
    const rank = a => a.rank ? `Plan #${a.rank}` : '';
    const last = a => a.last ? cap(a.last) : `No update since ${time(a.at_ms)}`;
    const next = a => cap(a.next || (!a.outputs?.length ? 'No output yet' : ''));
    const askLead = a => link('Ask about this', a.ask);
    const detail = (a,label='Request') => a ? link(label,a.detail) || button(label,'request',a.id) : '';
    const byId = new Map(d.requests.map(a=>[a.id,a]));
    const runById = new Map(d.runs.map(r=>[r.id,r]));
    const outputById = new Map(d.outputs.map(o=>[JSON.stringify([o.kind,o.target]),o]));
    const open = (o,style='link') => button(o.kind==='report'?'Read report':o.kind==='pr'?'Compare':o.review?'Review result':'View result','output',JSON.stringify([o.kind,o.target]),style);
    const action = a => {
        const run = runById.get(a.runs?.[0]), out = d.outputs[a.outputs?.[0]];
        return run ? link('Live output',run.live,'') : out ? open(out,'') : askLead(a);
    };
    const empty = text => `<div class="empty">${s.source!=='all'||s.query?'No matches. '+button('Clear filter','filter','all'):text}</div>`;
    const ask = a => `<div class="row ask"><div class="flex">${origin(a)}${time(a.at_ms)}<span class="meta">· ${esc(a.channel)}</span><span class="push">${state(a)}</span></div><h3>${quote(a)}</h3><p>${last(a)}</p><p class="mut">${next(a)}</p><div class="actions">${action(a)}${detail(a,'Open request →')}<span class="push meta">${rank(a)}</span></div></div>`;
    const priority = a => `<div class="row plan"><span class="rank">${a.rank}</span><div><div class="flex"><b>${cap(a.title,72)}</b>${origin(a)} ${a.rank===1?'<span class="blue meta">First</span>':''}</div><div class="meta">${cap(a.why)}</div></div>${detail(a,'Details')}</div>`;
    function agent(r) {
        const a = byId.get(r.request);
        const initials = (r.agent||'?').split(/\s+/).slice(0,2).map(w=>w[0]).join('').toUpperCase();
        return `<div class="row agent"><span class="avatar">${esc(initials)}</span><div><div class="flex"><b>${esc(r.agent||'Agent unknown')}</b><span class="meta">· ${esc(r.stage)}</span><span class="meta push">Since ${time(r.since_ms)}</span></div><p>${link(cap(r.title),r.detail)||cap(r.title)} · ${esc(r.state)}</p><p>${r.line ? time(r.line_ms)+' &nbsp;'+cap(r.line) : 'Last signal '+time(r.seen_ms)}</p><div class="flex">${origin(a)} ${link('Live output',r.live)} ${detail(a)}<span class="push">${askLead(r)}</span></div></div></div>`;
    }
    function result(o) {
        const a = byId.get(o.requests.find(id=>match(byId.get(id))) || o.requests[0]);
        const meta = `${esc(o.author||'Author unknown')} · ${cap(a?.title||o.target,72)}`;
        const actions = `<div class="actions">${open(o,o.review?'primary':'link')}${detail(a)}${link('Feedback',o.ask)}</div>`;
        if (o.review) return `<div class="review"><div class="preview"><div class="cover">${cap(o.kind,20)}</div><div><h3>${cap(o.title)}</h3><div class="meta">${origin(a)} · ${meta} · ${time(o.at_ms)}</div><div>${cap(o.detail||'No instructions yet')}</div></div></div>${actions}</div>`;
        return `<div class="row result"><div class="flex"><span class="label blue">${esc(o.kind)}</span> ${origin(a)}<span class="push">${time(o.at_ms)}</span></div><h3>${cap(o.title)}</h3><div class="meta">${meta}</div>${actions}</div>`;
    }
    function decision() {
        const n = d.needs.find(n=>match(byId.get(n.request)));
        const count = d.decisions ?? d.needs.length;
        if (!n) return `<div class="flex decision">Needs you · ${d.unknownNeeds?'Decisions unknown':count?button(`${count} decision${count===1?'':'s'} outside this filter`,'filter','all'):'No open decisions'}</div>`;
        return `<div class="decision flex"><span class="label amber">◇ Needs you · ${count}</span><div class="reason"><h3>${cap(n.title)}</h3><div class="meta">${cap(n.reason,200)}</div></div><div class="actions push">${link('Open →',n.open,'')}${link('Talk to lead',n.ask,'gold')}</div></div>`;
    }
    function rows() {
        const list = d.requests.filter(a=>match(a)&&[a.id,a.title,a.words,a.channel,a.state,a.last,a.next].join(' ').toLowerCase().includes(s.query.trim().toLowerCase()));
        const render = a => `<div class="ledger row"><div>${origin(a)}<div class="meta">${time(a.at_ms)}</div></div><div><h3>${quote(a,260)}</h3>${link(esc(a.channel)+' ↗',a.source)||detail(a,esc(a.channel)+' ↗')}</div><div>${state(a)}<div class="meta">${rank(a)}</div></div><div>${last(a)}<div class="meta">${next(a)}</div></div><div>${action(a)}${detail(a,'Details →')}</div></div>`;
        box.querySelector('.rows').innerHTML = paged(list,render,empty('No requests yet.'));
    }
    function paged(list,render,none) {
        const size = 24;
        s.page = Math.max(0,Math.min(s.page,Math.ceil(list.length/size)-1));
        const start = s.page*size;
        return list.length ? list.slice(start,start+size).map(render).join('')+`<div class="base flex">${start?button('← Previous','page',s.page-1):''}<span class="meta">${start+1}–${Math.min(start+size,list.length)} of ${list.length}</span>${start+size<list.length?button('Next →','page',s.page+1):''}</div>` : none;
    }
    function draw() {
        const ledger = s.view==='asks', home = s.view==='overview';
        const items = d.requests.filter(match), asks = s.source==='all'?items.filter(a=>a.origin==='owner'):items;
        const plan = items.filter(a=>a.rank).sort((a,b)=>a.rank-b.rank);
        const runs = d.runs.filter(r=>match(byId.get(r.request)));
        const out = d.outputs.filter(o=>o.requests.length?o.requests.some(id=>match(byId.get(id))):match(null));
        const waiting = out.filter(o=>o.review), recent = out.filter(o=>!o.review);
        const count = d.decisions ?? d.needs.length;
        const totalInputs = d.counts ? Object.values(d.counts).reduce((x,y)=>x+y,0) : d.requests.length;
        const countFor = id => id==='all'?totalInputs:d.counts?.[id]??d.requests.filter(a=>a.origin===id).length;
        const filters = Object.entries(sources).filter(([id])=>id!=='unknown'||s.source===id||d.hasUnknown||countFor(id)).map(([id,name])=>`<button class="filter ${s.source===id?'active':''}" data-cmd="filter" data-id="${id}" aria-pressed="${s.source===id}">${name}<span>${countFor(id)}</span></button>`).join('');
        const more = (id,n,max=3) => n>max?`<div class="base">${button(`Show all ${n} →`,'view',id)}</div>`:'';
        const title = {overview:'Working overview',asks:'Your asks',outputs:'Outputs',plan:'Priorities',runs:'Now'}[s.view];
        const total = s.source==='all' ? d.runsTotal ?? runs.length : runs.length;
        const summary = ledger?'Newest first · Sorted by the original request time':`${d.unknownLive?'Live state unknown':`${total} agent${total===1?'':'s'} working`} &nbsp; · &nbsp; ${waiting.length} to review &nbsp; · &nbsp; <span class="amber">${d.unknownNeeds?'Decisions unknown':count?`${count} open decision${count===1?'':'s'}`:'No open decisions'}</span>`;
        const header = `<header><nav><span class="flex brand"><svg class="logo" viewBox="0 0 28 28" fill="none" stroke="currentColor" stroke-width="2.3"><path d="M2 21V9l8 5V9l8 5V4h6v19H2zM6 19h4m4 0h4"/></svg><b>Factory</b></span><span class="sep">/</span><b>${esc(d.name)}</b><span class="tabs">${button('Overview','view','overview','tab'+(home?' active':''))}${button('Your asks','view','asks','tab'+(ledger?' active':''))}</span></nav><span class="push meta wide">${date(d.now)} · ${time(d.now)}</span><span class="mint wide">${d.readOnly?'Read only':'✓ Connected'}</span>${link('&gt;_ &nbsp; Talk to lead',d.lead,'')}</header>`;
        const tools = `<div class="flex summary"><h1>${title}</h1><span class="meta">${summary}</span><span class="push meta">${home?'Updated at '+time(d.now):button('← Overview','view','overview')}</span></div><div class="tools"><span class="label">Source</span><div class="filters">${filters}</div>${s.source!=='all'||s.query?button('Clear filter','filter','all'):''}<span class="push meta">${ledger?'<input type="search" placeholder="Search requests and updates" aria-label="Search requests">':`${items.length} of ${d.requests.length} requests · All sections`}</span></div>`;
        let body;
        if (ledger) body = '<section><div class="head ledger label"><span>Source / time</span><span>Original request</span><span>State / priority</span><span>Last update and next step</span><span>Open</span></div><div class="rows"></div></section>';
        else if (!home) body = `<section>${s.view==='plan'?paged(plan,priority,empty('No rank')):s.view==='runs'?paged(runs,agent,empty('Idle')):paged(out,result,empty('No output yet'))}</section>`;
        else body = `${decision()}<div class="grid"><div class="stack"><section>${head(0,['all','owner'].includes(s.source)?'Your asks':'Requests',asks.length,'Newest first')}${asks.slice(0,limit('requests')).map(ask).join('')||empty('No requests yet.')}<div class="base flex">${button('Open full ledger →','view','asks')}<span class="push meta">${Math.min(limit('requests'),asks.length)} of ${asks.length}</span></div></section>
        ${s.source==='all'?['factory','imported','unknown'].map(k=>{const group=items.filter(a=>a.origin===k);return group.length?`<section><details class="base"><summary><b>${sources[k]}</b> · ${group.length}</summary>${group.slice(0,3).map(ask).join('')}${button('Show all →','filter',k)}</details></section>`:''}).join(''):''}</div>
        <div class="stack"><section>${head(1,'Priorities',plan.length,'Order across all sources')}${plan.slice(0,limit('priorities')).map(priority).join('')||empty('No rank')}${more('plan',plan.length,limit('priorities'))}</section><section>${head(2,'Now',total,'Active agents')}${runs.slice(0,limit('runs')).map(agent).join('')||empty(d.unknownLive?'Live state unknown':'Idle')}${more('runs',runs.length,limit('runs'))}</section></div>
        <section class="outputs">${head(3,'Outputs',out.length,button('All outputs →','view','outputs'))}<div class="sub label ${waiting.length?'amber':''}">Waiting for your review · ${waiting.length}</div>${waiting.slice(0,1).map(result).join('')||'<p></p>'}${more('outputs',waiting.length,1)}<div class="sub label recent">Recent results</div>${recent.slice(0,3).map(result).join('')||empty('No output yet')}</section></div>`;
        const footer = `<footer><span>${esc(d.name)} · ${esc(d.state)}</span>${link('WENT WRONG · '+(d.wrongTotal||d.wrong.length||(d.stale?'Unknown':'✓ No failures')),d.health)}<span>Stopped requests: ${d.requests.filter(a=>a.state==='Stopped').length}</span>${link('Round',d.round)}${link('Working view',d.working)}${link('Health',d.health)}</footer>`;
        if (d.counts || d.outputsTotal>d.outputs.length) body=`<p class="amber">Preview: ${d.requests.length} of ${totalInputs} inputs · ${d.outputs.length} of ${d.outputsTotal} outputs. Ask the lead for the full record.</p>`+body;
        box.innerHTML = header+`<div class="body">${d.stale?`<p class="amber">${esc(d.stale)}</p>`:''}${d.wrong.slice(0,3).map(w=>`<p class="amber">! ${cap(w)}</p>`).join('')}${tools}${body}${footer}</div><dialog aria-labelledby="overview-title"></dialog>`;
        const extra = root.querySelector('template[data-workflow]');
        if (home && extra) {
            const cards = extra.content.cloneNode(true);
            for (const a of cards.querySelectorAll('a[href]')) {
                const url = a.getAttribute('href');
                if (url.startsWith('https://factory.canvas.invalid/')) a.href = 'https://factory.canvas.invalid/'+root.dataset.frame+'/'+url.split('/').pop();
            }
            box.querySelector('.grid').before(cards);
        }
        if (home && d.order?.length) {
            const grid = box.querySelector('.grid');
            const cards = new Map(Array.from(grid.querySelectorAll('[data-section]'), h => [h.dataset.section, h.parentElement]));
            cards.set('requests', cards.get('requests').parentElement);
            // Keep the four core answers even when a file omits one.
            const order = [...new Set([...d.order,...keys])].filter(key => cards.has(key));
            const middle = document.createElement('div');
            middle.className = 'stack';
            middle.append(cards.get(order[1]), cards.get(order[2]));
            grid.replaceChildren(cards.get(order[0]), middle, cards.get(order[3]));
        }
        if (ledger) { box.querySelector('input[type=search]').value=s.query; rows(); }
        if (s.modal) show(...s.modal);
        prepare(box);
    }
    function show(cmd,id) {
        const a = byId.get(id), o = outputById.get(id);
        let title,content;
        if (cmd==='request' && a) {
            title=a.title;
            const results=d.outputs.filter(r=>r.requests.includes(id));
            content=`${origin(a)} · ${esc(a.channel)} · ${time(a.at_ms)}<p><b>${quote(a,Infinity)}</b></p>${state(a)} ${rank(a)}<p>${esc(a.last)||last(a)}</p><p>${esc(a.next)}</p>${results.map(r=>`<p>${esc(r.title)} · ${open(r)}</p>`).join('')||'<small>No output yet</small>'}<div class="actions">${link('Open source ↗',a.source)}${link('Open board',a.board)}${askLead(a)}</div>`;
        } else if (cmd==='output' && o) {
            title=o.title;
            content=`${esc(o.kind)} · ${esc(o.author)} · ${time(o.at_ms)}<p>${esc(o.detail)}</p><p>${esc(o.target)}</p><div class="actions">${link(o.kind==='report'?'Read report':'Open',o.open,'primary')||'No preview available'}${o.requests.map(id=>detail(byId.get(id))).join('')}${askLead(o)}</div>`;
        } else { s.modal=null; return; }
        const dlg=box.querySelector('dialog');
        s.modal=[cmd,id];
        dlg.innerHTML=`<div class="head"><h2 id="overview-title">${esc(title)}</h2>${button('×','close','','push')}</div><div class="row">${content}</div>`;
        dlg.onclose=()=>{if(dlg.isConnected)s.modal=null;};
        if(!dlg.open) dlg.showModal();
    }
    // Native activation also works in script-disabled WebView2. The host polls
    // the checkbox state, like the report reader. Only local view changes use it.
    function prepare(scope) {
        for (const button of scope.querySelectorAll('button[data-cmd]')) {
            const label = document.createElement('label');
            label.className = button.className;
            Object.assign(label.dataset,button.dataset);
            const input = document.createElement('input');
            input.type='checkbox'; input.setAttribute('role','button');
            input.setAttribute('aria-label',button.textContent);
            if (button.hasAttribute('aria-pressed')) input.setAttribute('aria-pressed',button.getAttribute('aria-pressed'));
            label.append(input,...button.childNodes); button.replaceWith(label);
        }
    }
    box.refreshWindow = () => {
        const search = box.querySelector('input[type=search]');
        if (search && search.value !== s.query) { s.query=search.value; s.page=0; rows(); prepare(box.querySelector('.rows')); }
        const input = box.querySelector('input[type=checkbox]:checked');
        if (!input) return;
        input.checked=false;
        const target=input.parentElement;
        const {cmd,id}=target.dataset;
        if(cmd==='close') { s.modal=null; box.querySelector('dialog').close(); return; }
        if(cmd==='request'||cmd==='output') { show(cmd,id); prepare(box.querySelector('dialog')); return; }
        if(cmd==='filter') s.source=id;
        if(cmd==='view') s.view=id;
        if(cmd!=='page') s.query='';
        s.page=cmd==='page'?Number(id):0;
        draw(); window.scrollTo(0,0);
    };
    box.onchange=box.refreshWindow;
    box.oninput=box.refreshWindow;
    draw();
    if(s.focus) box.querySelector('input[type=search]')?.focus({preventScroll:true});
}
