// Executed by the dashboard host, never by report content. All links are
// indices into the current Rust frame. A paused feed must rebind by identity.
function factoryReading(root, css) {
    const view = root.querySelector('#reading');
    if (!view) return;
    if (css && !document.getElementById('reading-style')) {
        const sheet = document.createElement('style');
        sheet.id = 'reading-style'; sheet.textContent = css; document.head.append(sheet);
    }
    const d = JSON.parse(root.querySelector('#reading-data')?.content.textContent ?? view.dataset.page);
    const old = view.state;
    const state = view.state = old && old.key === d.key && old.factory === d.factory ? old : {key:d.key, factory:d.factory, source:0};
    const origins = ['All','Asked by you','Found by the factory','Imported','Source unknown'];
    const esc = s => String(s ?? '').replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;').replaceAll("'",'&#39;');
    const clean = s => String(s ?? '').replace(/<!--[\s\S]*?(?:-->|$)/g,'').replace(/```(?:json|jsonl)\s[\s\S]*?(?:```|$)/gi,'')
        .replace(/\{\s*"[^"\n]+"\s*:[\s\S]*?\}(?=\s*(?:$|\n))/g,'').replace(/<\/?[a-z][^>]*>/gi,'').split('\n').filter(line => {
            if (!/^\s*[[{]/.test(line)) return true;
            try { JSON.parse(line); return false; } catch { return true; }
        }).join('\n').trim();
    const text = s => esc(clean(s));
    const markdown = s => text(s).replace(/^#{1,6} (.+)$/gm,'<b>$1</b>').replace(/\*\*([^*]+)\*\*/g,'<strong>$1</strong>').replace(/`([^`]+)`/g,'<code>$1</code>').replace(/\n/g,'<br>');
    const time = at => at ? new Date(at).toISOString().slice(11,16) : 'Time unknown';
    const day = at => Math.floor(at / 86400000);
    const date = at => !at ? 'Date unknown' : day(at) === day(d.now) ? 'Today' : (day(at) === day(d.now)-1 ? 'Yesterday · ' : '') + new Date(at).toLocaleDateString('en-GB',{timeZone:'UTC',day:'numeric',month:'long'});
    const href = i => Number.isSafeInteger(i) ? ` href="https://factory.canvas.invalid/${esc(root.dataset.frame)}/${i}"` : '';
    const link = (i,label,cls='') => href(i) ? `<a class="${cls}"${href(i)}>${label}</a>` : '';
    const icon = id => `<svg aria-hidden="true" viewBox="0 0 24 24"><path d="${({pulse:'M1 12h5l4-9 4 18 4-9h5',chat:'M3 4h18v14H9l-6 4zM7 9h10M7 13h6',doc:'M5 2h9l5 5v15H5zM14 2v6h5M9 12h6m-6 4h6'})[id]}"/></svg>`;
    const tag = (s,cls='blue') => `<span class="tag ${cls}">${text(s)}</span>`;
    const sidebar = () => `<aside><div class="label">Goal</div><h2>${text(d.goal || d.parent || 'No goal')}</h2><hr>
        <h2 class="row">Priorities <small class="end">${d.planTotal ?? d.plan.length} items</small></h2>
        ${d.plan.map((p,i)=>link(p.link,`<i>${i+1}</i><span><b>${text(p.title)}</b><small>${origins[p.source]}</small><small class="blue">${text(p.status)}</small></span>`, `rank ${p.key===d.key?'selected':''}`)).join('')}
        <hr><h2>Your latest asks</h2>${d.asks.map(a=>link(a.link,`<time>${date(a.at)}, ${time(a.at)}</time>“${text(a.title).slice(0,220)}”<small class="blue">${text(a.status)}</small>`,'recent')).join('')}</aside>`;

    function detail() {
        const last = d.history.at(-1), run = d.runs[0];
        const field = (name,value) => `<div><dt>${name}</dt><dd>${value}</dd></div>`;
        const progress = d.total ? `<b>${d.done} of ${d.total} steps done</b>` : '';
        const segments = d.total ? `<div class="segments" aria-hidden="true">${Array.from({length:d.total},(_,i)=>`<i class="${i<d.done?'done':i===d.done && run?'current':''}"></i>`).join('')}</div>` : '';
        const trail = `<ol class="trail">${d.history.slice(-5).map(h=>`<li><time>${time(h.at)}</time>${text(h.text)}<small>${text(h.by)}</small></li>`).join('')}</ol>`;
        const proof = d.proof.map(p=>{
            const label = `${icon('doc')} ${text(p.text)} <small>${text(p.kind)} ${p.checked?'✓ Checked':''}</small>`;
            return link(p.link,label,'file') || `<div class="file">${label}</div>`;
        }).join('');
        return `<div class="crumb">${text(d.name)} <span>/</span> ${link(d.parentLink,text(d.parent)) || (d.kind==='Request'?'Your asks':text(d.kind))} <span>/</span> ${date(d.at)}, ${time(d.at)}</div>
        <div class="row"><h1>${text(d.title)}</h1>${tag(origins[d.source])}${link(d.activity,'View activity →','end')}</div>
        <div class="intro">${text(d.by || origins[d.source])} · ${time(d.at)} UTC · ${d.rank?`Priority ${d.rank} of ${d.planTotal} · Queue order`:'No rank'} · ${text(d.stage || run?.stage || (run?'Working':'Idle'))}</div>
        <div class="grid"><article class="panel"><div class="actions row">${link(d.lead,icon('chat')+' Ask the lead about this','btn primary')}${link(d.links.task,'Open in Tasks','btn')}</div>
        <dl>${field('Summary',`<strong>${text(d.summary || d.title || 'No summary yet')}</strong>`)}
        ${field('Status',`<div class="row">${tag(d.status || 'Unknown',run?.error?'warn':'mint')}${progress}</div>${text(run?.title || d.stage)}${segments}`)}
        ${field('Why',markdown(d.why || d.goal || 'No reason recorded'))}
        ${field('What was done',last?`${markdown(last.text)}<p class="sub">Last confirmed at ${time(last.at)} · ${text(last.by)}</p>`:'No update yet')}
        ${field('Evidence',proof || 'No output yet')}
        ${field('Next',markdown(d.next || 'No next step recorded'))}</dl>
        <details><summary>Original text · ${text(d.by || origins[d.source])}, ${time(d.at)}</summary><p>${markdown(d.original) || 'No original text available'}</p></details></article>
        <div class="stack">${(d.runs.length?d.runs:[{}]).map((r,i)=>`<section class="panel"><div class="row cap">${icon('pulse')}<h2>${text(r.by || 'History')}</h2><span class="end">${tag(r.error?'! Failed':r.status || (r.title?'▶ Working':'Idle'),r.error?'warn':'mint')}</span></div>
        <div class="pad"><b>${text(r.title)}</b>${r.at?`<small>Started at ${time(r.at)} · ${text(r.stage)}</small>`:''}${text(r.error)}${i?'':trail}</div>${link(r.link,'Open run transcript →','bottom')}</section>`).join('')}
        ${d.steps.length?`<section class="panel"><h2 class="cap">Steps</h2>${d.steps.map(s=>link(s.link,`${text(s.title)} · ${text(s.status)}`,'bottom')).join('')}</section>`:''}
        <section class="panel"><div class="row cap">${icon('chat')}<h2>Report comments</h2></div><div class="pad">No comments yet</div></section></div></div>`;
    }

    function feed() {
        const id = e => JSON.stringify([e.at,e.loop,e.word,e.title,e.by,e.text]);
        const fresh = new Map(d.events.map(e=>[id(e),e]));
        if (!state.events) state.events = d.events;
        const known = new Set(state.events.map(id));
        const added = d.events.filter(e=>!known.has(id(e))).length;
        const groups = new Map(), all = [];
        for (const e of [...state.events].sort((a,b)=>b.at-a.at)) {
            if (e.word==='Nothing' && e.loop && e.at) {
                const key = JSON.stringify([e.loop,day(e.at)]);
                if (groups.has(key)) { groups.get(key).push(e); continue; }
                groups.set(key,[e]); all.push({...e, checks:groups.get(key)});
            } else all.push(e);
        }
        const matches = i => all.filter(e=>!i || e.source===i);
        const rows = matches(state.source);
        if (!rows.some(e=>id(e)===state.chosen)) state.chosen = id(rows[0] || {});
        const chosen = rows.find(e=>id(e)===state.chosen);
        const headline = e => e.checks ? `${text(e.title)} · ${e.checks.length} ${e.checks.length===1?'check':'checks'} found nothing.` : text(e.loop ? e.text || e.title : e.title) || 'Result unknown';
        const since = d.since;
        let previous;
        const items = rows.map((e,i)=>{
            const label = date(e.at) + (since && day(e.at)===day(since) ? e.at>since?` · Since ${time(since)}`:' · Before your visit':'');
            const dayHead = label===previous?'':`<div class="day label">${label}</div>`; previous=label;
            const glyph = ({Nothing:'↻',Failed:'!',Unknown:'?',Found:'+',Request:'↑',Run:'▶','Needs you':'◆'})[e.word] || '✓';
            const selected = chosen===e;
            return `${dayHead}<button data-event="${i}" class="event ${e.checks?'quiet':''} ${selected?'selected':''}" aria-pressed="${selected}"><time>${time(e.at)}</time><span class="icon ${glyph==='!'?'warn':glyph==='✓'?'mint':'blue'}">${glyph}</span><span><strong>${headline(e)}</strong><small>${text(e.by || (e.loop?e.title:''))} · ${e.word==='Unknown'?'Result unknown':text(e.word)} · ${origins[e.source]}</small></span><span class="blue">›</span></button>`;
        }).join('');
        const e = chosen;
        state.ids = rows.map(id);
        return `<div class="crumb">${text(d.name)} <span>/</span> Activity</div><h1>Activity</h1>
        <div class="intro">${since?`Since your last visit at ${time(since)} · ${rows.filter(r=>r.at>since).length} updates · `:''}Newest first · UTC ${added?`<button data-new>Show new · ${added}</button>`:''}</div>
        <div class="row filters">${origins.map((s,i)=>i===4 && !matches(i).length?'':`<button data-source="${i}" class="${state.source===i?'active':''}" aria-pressed="${state.source===i}">${s} &nbsp; ${matches(i).length}</button>`).join('')}<small class="end">${rows.length} of ${all.length} entries</small></div>
        <div class="grid"><section class="panel" aria-label="Outcomes">${items || '<p class="pad">No updates here. Select All to clear the filter.</p>'}</section>
        ${e?`<section class="panel record"><div class="cap row">${icon(e.checks?'pulse':'doc')}<h2>${e.checks?'Loop history':'Activity detail'}</h2></div><div class="pad"><div class="sub">${date(e.at)} · ${e.checks?'Last check at ':''}${time(e.at)}</div><h2>${headline(e)}</h2>${tag(origins[e.source])}<p>${markdown(e.text || (e.word==='Unknown'?'Result unknown':''))}</p><div class="sub">${text(e.by || e.title)} · ${text(e.word)}</div>
        ${e.checks?`<hr><h3>All ${e.checks.length} checks</h3><div class="attempts">${e.checks.map(a=>`<div><time>${time(a.at)}</time> ✓ No findings · ${text(a.text)} ${a.took?`${a.took} ms`:''}</div>`).join('')}</div>`:''}</div>
        ${link(fresh.get(id(e))?.link,({Report:'Read the report',Request:'Open your ask',Run:'Open run transcript'})[e.word] || 'Open record','bottom')}</section>`:''}</div>`;
    }

    function paint() {
        const open = view.querySelector('details')?.open;
        view.innerHTML = `<div class="row bar">${link(d.home,'← Back')}<b>${text(d.name)}</b>${link(d.activity,icon('pulse')+' Activity')}${link(d.lead,icon('chat')+' Talk to the lead','btn primary')}<span class="end">${d.emergency?'■ Emergency stop · ':''}${d.needs??0} decisions · ${d.failures??0} failures</span>${link(d.health,'Health and stop','warn')}</div><div class="shell">${sidebar()}<div class="reading-body">${d.kind==='Activity'?feed():detail()}</div></div>`;
        if (open && view.querySelector('details')) view.querySelector('details').open = true;
    }
    view.onclick = event => {
        const button = event.target.closest('button');
        if (!button) return;
        const b = button.dataset;
        if (b.new != null) state.events = d.events;
        else if (b.source != null) state.source = Number(b.source);
        else if (b.event != null) state.chosen = state.ids[b.event];
        else return;
        paint();
        view.querySelector(b.source != null?'.filters .active':'.event.selected')?.focus({preventScroll:true});
        if (b.event != null && innerWidth<=950) view.querySelector('.record')?.scrollIntoView();
    };
    paint();
}
