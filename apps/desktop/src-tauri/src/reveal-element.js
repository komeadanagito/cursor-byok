//! Locates a selected element after client-side rendering completes.
(selector) => {
  let attempts = 0;
  const find = () => {
    const node = document.querySelector(selector);
    if (!node) {
      if (++attempts < 40) setTimeout(find, 125);
      return;
    }
    node.scrollIntoView({block:"center"});
    node.animate([{ outline:"3px solid #3b82f6" }, { outline:"3px solid transparent" }], 3200);
  };
  find();
}
