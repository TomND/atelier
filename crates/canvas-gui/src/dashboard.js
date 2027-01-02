// Fixed host function. Only Rust-rendered, escaped fragments enter the template.
// No page script, dynamic code generation or generic command proxy.
function applyFactoryPatch(change, overview) {
    const started = performance.now();
    const root = document.querySelector('body > main');
    if (!root || root.dataset.frame !== change.base) return 'resync';
    const rows = root.querySelectorAll(':scope > .part');
    if (change.at + change.remove > rows.length) return 'resync';
    const block = document.createElement('template');
    block.innerHTML = change.insert.join('');
    if (block.content.childElementCount !== change.insert.length) return 'resync';
    const added = Array.from(block.content.children);
    for (const part of added) root.decorateFactoryPart?.(part);
    const active = document.activeElement;
    if (root.overviewState) root.overviewState.focus = active?.matches('.factory-overview input[type=search]');
    const open = new Set(Array.from(root.querySelectorAll('details[open] summary'), s => s.querySelector('b')?.textContent));
    root.setAttribute('aria-busy', 'true');
    root.insertBefore(block.content, rows[change.at] || null);
    for (let i = 0; i < change.remove; ++i) rows[change.at + i].remove();
    for (const part of change.base === change.next ? rows : added) part.revealCurrent?.();
    const prefix = 'https://factory.canvas.invalid/';
    for (const link of root.querySelectorAll('a[href]')) {
        const url = link.getAttribute('href');
        if (!url.startsWith(prefix)) continue;
        link.setAttribute('href', prefix + change.next + '/' + url.split('/').pop());
    }
    for (const detail of root.querySelectorAll('details')) {
        if (open.has(detail.querySelector('summary b')?.textContent)) detail.open = true;
    }
    root.dataset.frame = change.next;
    const model = root.querySelector('template[data-overview]');
    if (model && !model.dataset.mounted) {
        overview(root, JSON.parse(model.content.textContent));
        model.dataset.mounted = 'true';
        for (const detail of root.querySelectorAll('.factory-overview details')) {
            if (open.has(detail.querySelector('summary b')?.textContent)) detail.open = true;
        }
    }
    // Never transfer keyboard focus to the action now occupying a removed row.
    if (active && !active.isConnected && document.activeElement === document.body) { root.tabIndex = -1; root.focus({preventScroll:true}); }
    for (const section of root.querySelectorAll('section[data-window]')) {
        const box = section.querySelector('.viewport');
        if (box.dataset.mounted) continue;
        const labels = JSON.parse(section.querySelector('template').content.textContent);
        const first = Number(section.dataset.window);
        const height = 36;
        // The row and its spacers must use exactly the same pitch at every
        // browser zoom. Keep list geometry independent of generic link styles.
        box.style.overflowAnchor = 'none';
        let start = -1, end = -1;
        function paint() {
            const from = Math.max(0, Math.floor(box.scrollTop / height) - 6);
            const to = Math.min(labels.length, Math.ceil((box.scrollTop + box.clientHeight) / height) + 6);
            if (from === start && to === end) return;
            const selected = box.contains(document.activeElement) ? document.activeElement.dataset.index : null;
            start = from; end = to;
            const fragment = document.createDocumentFragment();
            function space(n) {
                const div = document.createElement('div');
                div.style.height = n * height + 'px';
                fragment.append(div);
            }
            space(start);
            for (let i = start; i < end; i++) {
                const a = document.createElement('a');
                a.style.height = height + 'px';
                a.textContent = a.title = labels[i];
                a.href = prefix + root.dataset.frame + '/' + (first + i);
                a.dataset.index = i;
                a.setAttribute('aria-posinset', i + 1);
                a.setAttribute('aria-setsize', labels.length);
                fragment.append(a);
            }
            space(labels.length - end);
            box.replaceChildren(fragment);
            if (selected != null) (box.querySelector(`[data-index="${selected}"]`) || box).focus({preventScroll:true});
        }
        // Scroll events are coalesced by the browser. An extra animation-frame
        // callback can be suspended indefinitely in a background web view.
        box.addEventListener('scroll', paint, {passive:true});
        box.refreshWindow = paint;
        new ResizeObserver(paint).observe(box);
        box.addEventListener('keydown', e => {
            const i = Number(e.target.dataset.index ?? start);
            const target = {ArrowDown:i+1, ArrowUp:i-1, Home:0, End:labels.length-1}[e.key];
            if (target == null || target < 0 || target >= labels.length) return;
            e.preventDefault();
            if (target < start || target >= end) { box.scrollTop = target * height; paint(); }
            box.querySelector(`[data-index="${target}"]`)?.focus();
        });
        box.dataset.mounted = 'true';
        paint();
    }
    root.removeAttribute('aria-busy');
    root.dataset.patchMs = (performance.now() - started).toFixed(2);
    root.dataset.patchCount = 1 + Number(root.dataset.patchCount || 0);
    return 'applied';
}
