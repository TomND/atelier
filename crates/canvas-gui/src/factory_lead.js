// Only the app's own Ask link accepts a selection. It opens an editable draft.
function mountFactoryLead(root, css) {
    if (!root || root.dataset.leadMounted) return;
    root.dataset.leadMounted = 'true';
    const style = document.createElement('style');
    style.textContent = css;
    document.head.append(style);
    let picked = '';
    root.addEventListener('pointerdown', e => {
        picked = '';
        if (!e.target.closest('a.ask-lead')) return;
        const selection = window.getSelection();
        if (selection && root.contains(selection.anchorNode) && root.contains(selection.focusNode)) {
            picked = Array.from(selection.toString().trim()).slice(0, 850).join('');
        }
    }, true);
    root.addEventListener('click', e => {
        const a = e.target.closest('a.ask-lead');
        if (!a || !picked || !a.href.startsWith('https://factory.canvas.invalid/')) return;
        const original = a.getAttribute('href');
        a.setAttribute('href', original + '?quote=' + encodeURIComponent(picked));
        picked = '';
        setTimeout(() => { if (a.isConnected && a.search) a.setAttribute('href', original); }, 0);
    }, true);
}
