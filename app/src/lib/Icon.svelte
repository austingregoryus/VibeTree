<script>
  // 20×20 line icons drawn for VibeTree at 1.5px, in the spirit of Fluent's regular set.
  let { name, size = 16, label = '' } = $props();

  const P = {
    disk: 'M3 13.5V6.5A2.5 2.5 0 0 1 5.5 4h9A2.5 2.5 0 0 1 17 6.5v7M3 13.5A1.5 1.5 0 0 0 4.5 15h11a1.5 1.5 0 0 0 1.5-1.5M3 13.5V11h14v2.5M14 13h.01',
    broom: 'M12.5 3.5l-3 6M6 10.5h7l1.5 6h-10zM8.5 16.5l.5-2.5M11.5 16.5l-.5-2.5',
    apps: 'M4 4h5v5H4zM11 4h5v5h-5zM4 11h5v5H4zM11 11h5v5h-5z',
    search: 'M8.5 14a5.5 5.5 0 1 0 0-11 5.5 5.5 0 0 0 0 11zM12.5 12.5L17 17',
    chevR: 'M8 5l5 5-5 5',
    chevD: 'M5 8l5 5 5-5',
    chevL: 'M12 5l-5 5 5 5',
    up: 'M10 15V5M5.5 9.5L10 5l4.5 4.5',
    folder: 'M2.5 6A1.5 1.5 0 0 1 4 4.5h3.6l1.6 1.8h6.8A1.5 1.5 0 0 1 17.5 7.8v6.7a1.5 1.5 0 0 1-1.5 1.5H4a1.5 1.5 0 0 1-1.5-1.5z',
    file: 'M5.5 2.5h6l3.5 3.5v10a1.5 1.5 0 0 1-1.5 1.5h-8A1.5 1.5 0 0 1 4 16V4a1.5 1.5 0 0 1 1.5-1.5zM11 2.5V6.5h4',
    close: 'M5 5l10 10M15 5L5 15',
    min: 'M5 10h10',
    max: 'M5.5 5.5h9v9h-9z',
    restore: 'M7.5 5.5h7v7M5.5 7.5h7v7h-7z',
    refresh: 'M15.5 10a5.5 5.5 0 1 1-1.6-3.9M14.5 3v3.5H11',
    trash: 'M4 6h12M8 6V4.5h4V6M5.5 6l.8 10h7.4l.8-10M8.5 9v4.5M11.5 9v4.5',
    open: 'M11 3.5h5.5V9M16.5 3.5L9.5 10.5M14 12v3.5A1.5 1.5 0 0 1 12.5 17h-8A1.5 1.5 0 0 1 3 15.5v-8A1.5 1.5 0 0 1 4.5 6H8',
    terminal: 'M3 5.5A1.5 1.5 0 0 1 4.5 4h11A1.5 1.5 0 0 1 17 5.5v9a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 3 14.5zM6 8l2.5 2L6 12M10 12.5h4',
    zoom: 'M8.5 14a5.5 5.5 0 1 0 0-11 5.5 5.5 0 0 0 0 11zM12.5 12.5L17 17M8.5 6v5M6 8.5h5',
    shield: 'M10 2.5l6 2.5v4.5c0 4-2.6 6.6-6 8-3.4-1.4-6-4-6-8V5z',
    check: 'M4.5 10.5l3.5 3.5 7.5-8',
    copy: 'M7.5 7.5h8v9h-8zM4.5 12.5v-9h8',
    warn: 'M10 3l7.5 13.5h-15zM10 8.5v3.5M10 14.5h.01',
    info: 'M10 17.5a7.5 7.5 0 1 0 0-15 7.5 7.5 0 0 0 0 15zM10 9v5M10 6.5h.01',
    tray: 'M3 11.5l2-7h10l2 7v4a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1zM3 11.5h4l1 2h4l1-2h4',
    save: 'M4 3.5h9.5L16.5 6.5V16a.5.5 0 0 1-.5.5H4a.5.5 0 0 1-.5-.5V4a.5.5 0 0 1 .5-.5zM6.5 3.5v4h6v-4M6.5 16.5v-5h7v5',
    bolt: 'M11 2.5L4.5 11H10l-1 6.5L15.5 9H10z',
    clock: 'M10 17.5a7.5 7.5 0 1 0 0-15 7.5 7.5 0 0 0 0 15zM10 6v4l2.5 2.5',
    network: 'M3 7.5h14v5H3zM6 12.5V16M14 12.5V16M3.5 16h13M6 10h.01',
    usb: 'M7 2.5h6v6H7zM5.5 8.5h9v6a3 3 0 0 1-3 3h-3a3 3 0 0 1-3-3z',
    stop: 'M6 6h8v8H6z',
    pkg: 'M10 2.5l7 3.5v8L10 17.5 3 14V6zM3 6l7 3.5L17 6M10 9.5v8',
    layers: 'M10 3l7 4-7 4-7-4zM3 11l7 4 7-4',
    list: 'M7 5.5h10M7 10h10M7 14.5h10M3.5 5.5h.01M3.5 10h.01M3.5 14.5h.01',
    gauge: 'M3.5 14a6.5 6.5 0 1 1 13 0M10 14l3-4.5M10 14h.01',
    pie: 'M10 2.5v7.5h7.5A7.5 7.5 0 1 1 10 2.5zM12.5 2.9A7.5 7.5 0 0 1 17.1 7.5H12.5z',
  };
</script>

<svg
  width={size}
  height={size}
  viewBox="0 0 20 20"
  fill="none"
  stroke="currentColor"
  stroke-width="1.5"
  stroke-linecap="round"
  stroke-linejoin="round"
  role={label ? 'img' : undefined}
  aria-label={label || undefined}
  aria-hidden={label ? undefined : 'true'}
  style="flex:none"><path d={P[name] ?? ''} /></svg>
