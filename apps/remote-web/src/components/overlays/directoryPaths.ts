//! Builds absolute path segments using the connected computer's separator.
export function childPath(parent: string, name: string, separator: string) {
  return parent.endsWith(separator) ? parent + name : parent + separator + name;
}

export function breadcrumbs(path: string, separator: string) {
  const [drive, ...names] = path.split(separator);
  let current = drive + separator;
  const parts = [{ label: current, path: current }];
  for (const label of names) {
    if (!label) continue;
    current = childPath(current, label, separator);
    parts.push({ label, path: current });
  }
  return parts;
}
