import { useState } from 'react';

export type ImageHit = {
  original: string;
  preview?: string | null;
  title: string;
  url: string;
};

function httpsLink(value?: string | null) {
  if (!value?.startsWith('https://')) return false;
  try {
    const parsed = new URL(value);
    return !parsed.username && !parsed.password;
  } catch { return false; }
}

function Preview({ item }: { item: ImageHit }) {
  const [failed, setFailed] = useState(false);
  if (!item.preview || !httpsLink(item.preview) || failed) {
    return <small>{item.title || new URL(item.url).hostname}</small>;
  }
  return <img src={item.preview} referrerPolicy="no-referrer" loading="lazy" alt={item.title}
    onError={() => setFailed(true)} />;
}

export function ImageResults({ pictures, open, original, source }: {
  pictures: ImageHit[];
  open: (url: string) => void;
  original: string;
  source: string;
}) {
  return (
    <div className="chat-image-results">
      {pictures.filter(item => httpsLink(item.original) && httpsLink(item.url)).map((item, i) => (
        <div key={i}>
          <button type="button" title={item.title} onClick={() => open(item.original)}>
            <Preview key={item.preview} item={item} />
            <span>{original} ↗</span>
          </button>
          <button type="button" title={item.url} onClick={() => open(item.url)}>
            {source} · {new URL(item.url).hostname}
          </button>
        </div>
      ))}
    </div>
  );
}
