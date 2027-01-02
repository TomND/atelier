// Executed by the dashboard host, never by report content. All links are
// indices into the current Rust frame. A paused feed must rebind by identity.
function factoryReading(root, css) {
    const view = root.querySelector('#reading');
    if (!view) return;
    if (css && !document.getElementById('reading-style')) {
        const sheet = document.createElement('style');
        sheet.id = 'reading-style'; sheet.textContent = css; document.head.append(sheet);
    }
    const d = JSON.parse(root.querySelector('#reading-data').content.textContent);
    const old = view.state;
    const state = view.state = old && old.key === d.key && old.factory === d.factory ? old : {key:d.key, factory:d.factory, source:0};
    const origins = ['All','Asked by you','Found by the factory','Imported','Source unknown'];
    const esc = s => String(s ?? '').replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;').replaceAll("'",'&#39;');
    function clean(value) {
        const s = String(value ?? '').replace(/<!--[\s\S]*?(?:-->|$)/g,'').replace(/```(?:json|jsonl)\s[\s\S]*?(?:```|$)/gi,'').replace(/<\/?[a-z][^>]*>/gi,'');
        // Skip complete machine records, including nested objects with quoted
        // braces, without swallowing the sentences either side of a record.
        let out='', depth=0, quoted=false, start=0;
        for (let i=0;i<s.length;i++) {
            const c=s[i];
            if (!depth) {
                if ((c==='{' || c==='[') && /^[{[]\s*(?:"|\{|\[|\d|true|false|null|\}|\])/.test(s.slice(i))) {
                    start=i; depth=1;
                } else out+=c;
            } else if (quoted && c==='\\') i++;
            else if (c==='"') quoted=!quoted;
            else if (!quoted && (c==='[' || c==='{')) depth++;
            else if (!quoted && (c===']' || c==='}') && !--depth) {
                const part=s.slice(start,i+1);
                try { JSON.parse(part); } catch { out+=part; }
            }
        }
        return out.trim();
    }
    const text = s => esc(clean(s));
    const markdown = s => text(s).replace(/^#{1,6} (.+)$/gm,'<b>$1</b>').replace(/\*\*([^*]+)\*\*/g,'<strong>$1</strong>').replace(/`([^`]+)`/g,'<code>$1</code>').replace(/\n/g,'<br>');
    const time = at => at && Number.isFinite(new Date(at).valueOf()) ? new Date(at).toISOString().slice(11,16) : 'Time unknown';
    const day = at => Math.floor(at / 86400000);
    const date = at => !at ? 'Date unknown' : day(at) === day(d.now) ? 'Today' : (day(at) === day(d.now)-1 ? 'Yesterday · ' : '') + new Date(at).toLocaleDateString('en-GB',{timeZone:'UTC',day:'numeric',month:'long'});
    const href = i => Number.isSafeInteger(i) ? ` href="https://factory.canvas.invalid/${esc(root.dataset.frame)}/${i}"` : '';
    const link = (i,label,cls='') => href(i) ? `<a class="${cls}"${href(i)}>${label}</a>` : '';
    const actor = row => link(row.actor,text(row.by)+' →') || text(row.by);
    const discuss = (row,range='') => {
        const option = (i,label,cls) => Number.isSafeInteger(i) ? `<a class="${cls}" href="https://factory.canvas.invalid/${esc(root.dataset.frame)}/${i}${range}">${label}</a>` : '';
        return option(row.lead,icon('chat')+' Talk about this','btn primary')+option(row.newThread,'+ New thread','btn');
    };
    function pointAt(row,range='') {
        const box = view.querySelector('.bar .topic');
        if (box) box.innerHTML = discuss(row,range);
    }
    const icon = id => `<svg aria-hidden="true" viewBox="0 0 24 24"><path d="${({pulse:'M1 12h5l4-9 4 18 4-9h5',chat:'M3 4h18v14H9l-6 4zM7 9h10M7 13h6',doc:'M5 2h9l5 5v15H5zM14 2v6h5M9 12h6m-6 4h6'})[id]}"/></svg>`;
    const tag = (s,cls='blue') => `<span class="tag ${cls}">${text(s)}</span>`;
    function glance() {
        const cells = [['Now',d.nowWork,'Live state unknown'],['Latest input',d.latestInput,'No input yet'],
            ['Output',d.latestOutput,'No output yet'],['Health',d.healthLine,'Health unknown']];
        return `<section class="glance" aria-label="Factory at a glance">${cells.map(([label,row,empty])=>{
            const title = text(row?.title) || empty;
            return `<div><div class="label">${label}</div><div class="glance-value" title="${title}">${link(row?.link,title) || title}</div>
                ${href(row?.lead)?`<a class="discuss" aria-label="Discuss ${label}: ${title}" title="Discuss ${label}"${href(row.lead)}>${icon('chat')}</a>`:''}</div>`;
        }).join('')}</section>`;
    }
    const sidebar = () => `<aside><div class="label">Goal</div><h2>${text(d.goal || d.parent || 'No goal')}</h2><hr>
        <h2 class="row">Priorities <small class="end">${d.planTotal ?? d.plan.length} items</small></h2>
        ${d.plan.map((p,i)=>link(p.link,`<i>${i+1}</i><span><b>${text(p.title)}</b><small>${origins[p.source]}</small><small class="blue">${text(p.status)}</small></span>`, `rank ${p.key===d.key?'selected':''}`)).join('')}
        <hr><h2>Your latest asks</h2>${d.asks.map(a=>link(a.link,`<time>${date(a.at)}, ${time(a.at)}</time>“${text(a.title).slice(0,220)}”<small class="blue">${text(a.status)}</small>`,'recent')).join('')}</aside>`;

    function detail() {
        const last = d.history.at(-1), run = d.runs[0];
        const field = (name,value) => `<div><dt>${name}</dt><dd>${value}</dd></div>`;
        const progress = d.total ? `<b>${d.done} of ${d.total} steps done</b>` : '';
        const segments = d.total ? `<div class="segments" aria-hidden="true">${Array.from({length:d.total},(_,i)=>`<i class="${i<d.done?'done':i===d.done && run?'current':''}"></i>`).join('')}</div>` : '';
        const trail = `<ol class="trail">${d.history.slice(-5).map(h=>`<li><time>${time(h.at)}</time>${text(h.text)}<small>${actor(h)}</small></li>`).join('')}</ol>`;
        const earlier = d.history.length>5?`<details><summary>Earlier history · ${d.history.length-5}</summary>${d.history.slice(0,-5).map(h=>`<p>${date(h.at)} · ${time(h.at)} · ${actor(h)}<br>${text(h.text)}</p>`).join('')}</details>`:'';
        const proof = d.proof.map(p=>{
            const label = `${icon('doc')} ${text(p.text)} <small>${text(p.kind)} ${p.checked?'✓ Checked':''}</small>`;
            return link(p.link,label,'file') || `<div class="file">${label}</div>`;
        }).join('');
        return `<div class="crumb">${text(d.name)} <span>/</span> ${link(d.parentLink,text(d.parent)) || (d.kind==='Request'?'Your asks':text(d.kind))} <span>/</span> ${date(d.at)}, ${time(d.at)}</div>
        <div class="row"><h1>${text(d.title)}</h1>${tag(origins[d.source])}${link(d.activity,'View activity →','end')}</div>
        <div class="intro">${text(d.by || origins[d.source])} · ${time(d.at)} UTC · ${d.rank?`Priority ${d.rank} of ${d.planTotal} · Queue order`:'No rank'} · ${text(d.stage || run?.stage || (run?'Working':'Idle'))}</div>
        <div class="grid"><article class="panel"><div class="actions row">${discuss(d)}${link(d.links.task,'Open in Tasks','btn')}</div>
        <dl>${field('Summary',`<strong>${text(d.summary || d.title || 'No summary yet')}</strong>`)}
        ${field('Status',`<div class="row">${tag(d.status || 'Unknown',run?.error?'warn':'mint')}${progress}</div>${text(run?.title || d.stage)}${segments}`)}
        ${field('Why',markdown(d.why || d.goal || 'No reason recorded'))}
        ${field('What was done',last?`${markdown(last.text)}<p class="sub">Last confirmed at ${time(last.at)} · ${text(last.by)}</p>`:'No update yet')}
        ${field('Evidence',proof || 'No output yet')}
        ${field('Next',markdown(d.next || 'No next step recorded'))}</dl>
        <details><summary>Original text · ${text(d.by || origins[d.source])}, ${time(d.at)}</summary><p>${markdown(d.original) || 'No original text available'}</p></details></article>
        <div class="stack">${(d.runs.length?d.runs:[{}]).map((r,i)=>`<section class="panel"><div class="row cap">${icon('pulse')}<h2>${text(r.by || 'History')}</h2><span class="end">${tag(r.error?'! Failed':r.status || (r.title?'▶ Working':'Idle'),r.error?'warn':'mint')}</span></div>
        <div class="pad"><b>${text(r.title)}</b>${r.at?`<small>Started at ${time(r.at)} · ${text(r.stage)}</small>`:''}${text(r.error)}${i?'':trail}</div>${i?'':earlier}${link(r.link,'Open run transcript →','bottom')}</section>`).join('')}
        ${d.steps.length?`<section class="panel"><h2 class="cap">Steps</h2>${d.steps.map(s=>link(s.link,`${text(s.title)} · ${text(s.status)}`,'bottom')).join('')}</section>`:''}
        ${comments('Report comments')}</div></div>`;
    }

    function comments(title) {
        const open = d.threads.filter(t=>!t.closed).length;
        const selected = d.threads.find(t=>t.id===state.thread) || d.threads[0];
        const rows = d.threads.map((t,i)=>{
            const active = t===selected;
            const status = t.closed?'✓ Resolved':t.state==='acted' && t.proof?'✓ Acted on':t.state==='new'?'＋ New':'◉ Seen';
            const first = t.notes?.[0];
            const quote = t.passage?.quote;
            const messages = (t.notes||[]).map(n=>`<div class="message"><div class="row"><span class="avatar ${n.lead?'mint':'blue'}">${n.lead?'L':'Y'}</span><b>${n.lead?actor(n)||'Lead':'You'+(n.by?' via '+actor(n):'')}</b><time>${time(n.at_ms)}</time></div><p>${markdown(n.note.text || n.note.reaction?.replace('_',' '))}</p>${n.note.attachment?`<small>${text(n.note.attachment)}</small>`:''}</div>`).join('');
            return `<div class="thread ${active?'open':''}"><button data-thread="${i}" aria-expanded="${active}"><span class="pin">${i+1}</span>${text(t.item?.context || t.item?.title || 'Comment')}<span class="tag end ${t.closed?'':t.state==='new'?'warn':'mint'}">${status}</span></button>${active?`
            ${quote?`<blockquote>“${text(quote)}”</blockquote>${!state.pinned?.has(i)?'<small>Passage unavailable in this revision</small>':''}`:''}
            <div class="sub">${t.closed?'Resolved':t.state==='new'?'Saved · Waiting for the lead':t.proof?'New → Seen → Acted on':'The lead saw this. No change yet.'} · ${time(t.changed_ms || first?.at_ms)}</div>
            ${messages}${link(t.change,'View the change →','file')}<div class="row">${discuss(t)}</div>`:`<p class="sub">${text(first?.note.text)}</p>`}</div>`;
        }).join('');
        return `<section class="panel" id="comments"><div class="cap row">${icon('chat')}<h2>${title}</h2><small class="end">${open} open</small></div>${rows || '<div class="pad">No comments yet</div>'}</section>`;
    }

    function report() {
        let offset = 0;
        state.pinned = new Set();
        const selected = d.threads.find(t=>t.id===state.thread) || d.threads[0];
        // Match the same block and cell separators as reading::paper. A
        // section may cross headings, paragraphs and several table cells.
        const full = Array.from((d.blocks||[]).map(([kind,s])=>kind==='table'?s.map(r=>r.join('\t')).join('\n'):s).join('\n'));
        const pins = [];
        for (const [i,t] of d.threads.entries()) {
            if (!t.passage?.quote) continue;
            const start = t.passage.start ?? 0, end = start+Array.from(t.passage.quote).length;
            if (full.slice(start,end).join('')!==t.passage.quote) continue;
            state.pinned.add(i);
            pins.push({start,end,i,t});
        }
        pins.sort((a,b)=>a.start-b.start);
        function passage(tagName,s) {
            const chars = Array.from(s), start = offset;
            offset += chars.length+1;
            let at = 0, html = '';
            for (const pin of pins) {
                const {i,t} = pin, pos = Math.max(at,pin.start-start), end = Math.min(chars.length,pin.end-start);
                if (end<=pos) continue;
                const number = pin.start>=start?`data-pin="${i+1}"`:'';
                html += esc(chars.slice(at,pos).join(''))+`<button data-thread="${i}" class="passage ${t===selected?'active':''}" ${number}>${esc(chars.slice(pos,end).join(''))}</button>`;
                at=end;
            }
            return `<${tagName} data-start="${start}">${html}${esc(chars.slice(at).join(''))}</${tagName}>`;
        }
        const body = (d.blocks||[]).map(([kind,s])=>kind==='table'?`<table>${s.map((r,i)=>`<tr>${r.map(c=>passage(i?'td':'th',c)).join('')}</tr>`).join('')}</table>`:passage(kind==='h'?'h2':'p',s)).join('');
        return `<div class="crumb">${text(d.name)} <span>/</span> Reports <span>/</span> ${text(d.loop || d.by)}</div>
        <div class="row"><h1>${text(d.title)}</h1>${d.revision?tag('Revision '+d.revision):''}${link(d.ask,'Open your ask →','end btn')}</div>
        <div class="intro">${actor(d)} · ${date(d.at)}, ${time(d.at)} UTC · ${origins[d.source] || 'Source unknown'} ${(d.editions||[]).map((v,i)=>link(v,'Rev '+(i+1))).join(' ')}</div>
        <div class="grid"><article class="panel"><div class="cap row"><span class="label">${text(d.loop || 'Report')}</span><small class="end">Select a numbered passage to read comments.</small></div>
        <div class="paper">${body || text(d.notice || 'No text available')}</div>
        <div class="bottom">${link(d.ask,text(d.askTitle || 'Open your ask')+' →')} ${link(d.originalLink,'Read original →')}</div></article>
        <div class="stack"><div class="panel pad">Select text or a section to point the lead at it.<div id="selection"></div></div>${comments('Comments')}</div></div>`;
    }

    // Send only numeric offsets to the host. Rust extracts the quote from the
    // same immutable report edition. Pin numbers are CSS, not text offsets.
    function select(start,length) {
        const box = view.querySelector('#selection');
        if (!box || !Number.isSafeInteger(d.lead)) return;
        if (length>1200) { box.textContent = 'Select up to 1,200 characters.'; pointAt(d); return; }
        const range = `?range=${start},${length}`;
        pointAt(d,range);
        const label = document.createElement('label');
        label.className = 'excerpt';
        label.dataset.clearQuote = '';
        const excerpt = [];
        for (const el of view.querySelectorAll('.paper [data-start]')) {
            const pos = Number(el.dataset.start);
            if (pos >= start+length) break;
            const part = Array.from(el.textContent).slice(Math.max(0,start-pos),start+length-pos).join('');
            if (part) excerpt.push(part);
        }
        const quote = excerpt.join(' ');
        label.title = 'Clear selection: '+quote;
        label.innerHTML = `<input type="checkbox" role="button" aria-label="Clear selection"><span>“${esc(quote)}”</span> ×`;
        view.querySelector('.bar .topic').append(label);
        box.innerHTML = `<div class="row">${discuss(d,range)}</div>`;
    }
    function selection() {
        const sel = window.getSelection();
        if (!sel?.rangeCount || sel.isCollapsed) return;
        const range = sel.getRangeAt(0);
        const pos = (node,index) => {
            const part = (node.parentElement?.closest('[data-start]') || node.closest?.('[data-start]'));
            if (!part || !view.contains(part)) return null;
            const before = document.createRange();
            before.selectNodeContents(part); before.setEnd(node,index);
            return Number(part.dataset.start)+Array.from(before.toString()).length;
        };
        const a=pos(range.startContainer,range.startOffset), b=pos(range.endContainer,range.endOffset);
        if (a!=null && b!=null && b>a && view.selectionKey!==`${a}:${b}`) {
            view.selectionKey = `${a}:${b}`; select(a,b-a);
        }
    };

    function feed() {
        const id = e => JSON.stringify([e.at,e.loop,e.word,e.title,e.by,e.text,e.thread,e.subject]);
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
            const glyph = ({Nothing:'↻',Failed:'!',Refused:'!',Unknown:'?',Found:'+',Request:'↑',Run:'▶','Needs you':'◆'})[e.word] || '✓';
            const selected = chosen===e;
            return `${dayHead}<button data-event="${i}" class="event ${e.checks?'quiet':''} ${selected?'selected':''}" aria-pressed="${selected}"><time>${time(e.at)}</time><span class="icon ${glyph==='!'?'warn':glyph==='✓'?'mint':'blue'}">${glyph}</span><span><strong>${headline(e)}</strong><small>${text(e.by || (e.loop?e.title:''))} · ${e.word==='Unknown'?'Result unknown':text(e.word)} · ${origins[e.source]}</small></span><span class="blue">›</span></button>`;
        }).join('');
        const e = chosen;
        state.topic = e && fresh.get(id(e));
        state.ids = rows.map(id);
        return `<div class="crumb">${text(d.name)} <span>/</span> Activity</div><h1>Activity</h1>
        <div class="intro">${since?`Since your last visit at ${time(since)} · ${rows.filter(r=>r.at>since).length} updates · `:''}Newest first · UTC ${added?`<button data-new>Show new · ${added}</button>`:''}</div>
        <div class="row filters">${origins.map((s,i)=>i===4 && !matches(i).length?'':`<button data-source="${i}" class="${state.source===i?'active':''}" aria-pressed="${state.source===i}">${s} &nbsp; ${matches(i).length}</button>`).join('')}<small class="end">${rows.length} of ${all.length} entries</small></div>
        <div class="grid"><section class="panel" aria-label="Outcomes">${items || '<p class="pad">No updates here. Select All to clear the filter.</p>'}</section>
        ${e?`<section class="panel record"><div class="cap row">${icon(e.checks?'pulse':'doc')}<h2>${e.checks?'Loop history':'Activity detail'}</h2></div><div class="pad"><div class="sub">${date(e.at)} · ${e.checks?'Last check at ':''}${time(e.at)}</div><h2>${headline(e)}</h2>${tag(origins[e.source])}<p>${markdown(e.text || (e.word==='Unknown'?'Result unknown':''))}</p><div class="sub">${actor(fresh.get(id(e)) || {by:e.by}) || text(e.title)} · ${text(e.word)}</div>
        ${e.checks?`<hr><h3>All ${e.checks.length} checks</h3><div class="attempts">${e.checks.map(a=>`<div><time>${time(a.at)}</time> ✓ No findings · ${text(a.text)} ${a.took?`${a.took} ms`:''}</div>`).join('')}</div>`:''}</div>
        ${link(fresh.get(id(e))?.link,({Report:'Read the report',Request:'Open your ask',Run:'Open run transcript'})[e.word] || 'Open record','bottom')}<div class="bottom"><div class="row">${discuss(fresh.get(id(e)) || {})}<button class="back-event" data-back>← Back to update</button></div></div></section>`:''}</div>`;
    }

    function paint() {
        const open = old===state && view.querySelector('details')?.open;
        const focus = view.querySelector('input:focus')?.getAttribute('aria-label');
        const selectedRange = old===state && view.selectionKey;
        const content = d.kind==='Activity'?feed():d.kind==='Report'?report():detail();
        const topic = d.kind==='Activity'?state.topic:d.threads.find(t=>t.id===state.thread);
        view.innerHTML = `<div class="row bar">${link(d.home,'← Back')}<b>${text(d.name)}</b>${link(d.activity,icon('pulse')+' Activity')}<div class="row topic">${discuss(topic?.lead!=null?topic:d)}</div>${link(d.threadMenu,'Threads')}${d.currentThread?tag(d.currentThread):''}<span class="end">${d.emergency?'■ Emergency stop · ':''}${d.needs??0} decisions · ${d.failures??0} failures</span>${link(d.health,'Health and stop','warn')}</div>${glance()}<div class="shell">${sidebar()}<div class="reading-body">${content}</div></div>`;
        if (open && view.querySelector('details')) view.querySelector('details').open = true;
        if (d.warning) view.querySelector('.reading-body').insertAdjacentHTML('afterbegin',`<p class="warn">Read only · ${text(d.warning)}</p>`);
        // Plain WebView2 can suppress all event listeners. Native checkbox
        // activation works with scripts disabled, including keyboard Space.
        for (const heading of view.querySelectorAll('.paper h2')) {
            const pick = document.createElement('button');
            pick.dataset.section = heading.dataset.start;
            pick.className = 'section-pick'; pick.textContent = 'Select section';
            heading.after(pick);
        }
        for (const button of view.querySelectorAll('button')) {
            const label = document.createElement('label');
            label.className = button.className;
            for (const [k,v] of Object.entries(button.dataset)) label.dataset[k]=v;
            const input = document.createElement('input');
            input.type = 'checkbox'; input.setAttribute('role','button');
            input.setAttribute('aria-label',button.textContent);
            for (const attr of ['aria-expanded','aria-pressed']) if (button.hasAttribute(attr)) input.setAttribute(attr,button.getAttribute(attr));
            label.append(input,...button.childNodes); button.replaceWith(label);
        }
        view.selectionKey = '';
        const bar = view.querySelector('.bar');
        view.barSize?.disconnect();
        const fit = () => view.style.setProperty('--bar-height',`${bar.offsetHeight+10}px`);
        view.barSize = new ResizeObserver(fit); view.barSize.observe(bar); fit();
        if (selectedRange && d.kind==='Report') {
            const [a,b] = selectedRange.split(':').map(Number);
            select(a,b-a); view.selectionKey = selectedRange;
        }
        if (focus) Array.from(view.querySelectorAll('input')).find(el=>el.getAttribute('aria-label')===focus)?.focus({preventScroll:true});
    }
    view.refreshWindow = () => {
        selection();
        const input = view.querySelector('input:checked');
        if (!input) return;
        input.checked = false;
        const button = input.parentElement;
        const b = button.dataset;
        if (b.back != null) {
            const row = view.querySelector('.event.selected');
            row?.scrollIntoView({block:'center'}); row?.querySelector('input')?.focus({preventScroll:true}); return;
        }
        if (b.clearQuote != null) {
            window.getSelection()?.removeAllRanges(); view.selectionKey='';
            view.querySelector('#selection').replaceChildren(); pointAt(d);
            view.querySelector('.topic a')?.focus({preventScroll:true}); return;
        }
        if (b.section != null) {
            const start = Number(b.section);
            let end = start;
            for (const el of view.querySelectorAll('.paper [data-start]')) {
                if (Number(el.dataset.start)<start) continue;
                if (Number(el.dataset.start)>start && el.tagName==='H2') break;
                end = Number(el.dataset.start)+Array.from(el.textContent).length;
            }
            select(start,end-start); view.selectionKey=`${start}:${end}`; return;
        }
        if (b.thread != null) {
            state.thread = d.threads[b.thread].id; view.selectionKey=''; paint();
            view.querySelector('.thread.open input')?.focus({preventScroll:true});
            view.querySelector(button.matches('.passage')?'.thread.open':'.passage.active')?.scrollIntoView({block:'nearest'});
            return;
        }
        if (b.new != null) state.events = d.events;
        else if (b.source != null) state.source = Number(b.source);
        else if (b.event != null) state.chosen = state.ids[b.event];
        else return;
        paint();
        view.querySelector(b.source != null?'.filters .active input':'.event.selected input')?.focus({preventScroll:true});
        if (b.event != null && innerWidth<=950) view.querySelector('.record')?.scrollIntoView();
    };
    view.onchange = view.refreshWindow;
    document.onselectionchange = selection;
    paint();
}
