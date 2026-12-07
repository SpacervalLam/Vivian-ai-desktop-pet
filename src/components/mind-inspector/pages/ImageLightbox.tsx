import { useLayoutEffect, useRef } from 'react';

interface ImageLightboxProps {
  src: string;
  alt: string;
  origin?: HTMLButtonElement;
  onClose: () => void;
}

const fullImage = { transform: 'translate(0px, 0px) scale(1)', clipPath: 'inset(-64px round 0px)' };
const fadedImage = { ...fullImage, transform: 'scale(0.96)', opacity: 0 };

function thumbnailFrame(image: HTMLImageElement, origin: HTMLButtonElement): Keyframe {
  const thumbnail = origin.getBoundingClientRect();
  const preview = image.getBoundingClientRect();
  if (!origin.isConnected || !thumbnail.width || !thumbnail.height || !preview.width || !preview.height) {
    return fadedImage;
  }

  // Match the thumbnail's cover crop with a uniform scale so the image keeps its proportions.
  const scale = Math.max(thumbnail.width / preview.width, thumbnail.height / preview.height);
  const x = thumbnail.left + thumbnail.width / 2 - (preview.left + preview.width / 2);
  const y = thumbnail.top + thumbnail.height / 2 - (preview.top + preview.height / 2);
  const insetX = Math.max(0, (preview.width - thumbnail.width / scale) / 2);
  const insetY = Math.max(0, (preview.height - thumbnail.height / scale) / 2);
  return {
    transform: `translate(${x}px, ${y}px) scale(${scale})`,
    clipPath: `inset(${insetY}px ${insetX}px round ${12 / scale}px ${9 / scale}px)`,
  };
}

export default function ImageLightbox({ src, alt, origin, onClose }: ImageLightboxProps) {
  const imageRef = useRef<HTMLImageElement>(null);
  const backdropRef = useRef<HTMLDivElement>(null);
  const animations = useRef<Animation[]>([]);
  const closing = useRef(false);

  useLayoutEffect(() => {
    const image = imageRef.current;
    const backdrop = backdropRef.current;
    if (!image || !backdrop || !origin || window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;

    const options = { duration: 300, easing: 'cubic-bezier(.22, 1, .36, 1)' };
    animations.current = [
      image.animate([thumbnailFrame(image, origin), fullImage], options),
      backdrop.animate([{ opacity: 0 }, { opacity: 1 }], options),
    ];
    return () => animations.current.forEach((animation) => animation.cancel());
  }, [origin]);

  function close() {
    if (closing.current) return;
    const image = imageRef.current;
    const backdrop = backdropRef.current;
    if (!image || !backdrop || !origin || window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
      onClose();
      return;
    }

    closing.current = true;
    // Start from the current frame when the user closes before the opening motion ends.
    const { transform, clipPath, opacity } = getComputedStyle(image);
    const backdropOpacity = getComputedStyle(backdrop).opacity;
    animations.current.forEach((animation) => animation.cancel());

    const options: KeyframeAnimationOptions = { duration: 240, easing: 'cubic-bezier(.4, 0, .3, 1)', fill: 'forwards' };
    const shrink = image.animate([
      { transform: transform === 'none' ? fullImage.transform : transform, clipPath: clipPath === 'none' ? fullImage.clipPath : clipPath, opacity },
      { opacity: 1, ...thumbnailFrame(image, origin) },
    ], options);
    animations.current = [shrink, backdrop.animate([{ opacity: backdropOpacity }, { opacity: 0 }], options)];
    shrink.onfinish = onClose;
  }

  return (
    <div onClick={close} className="codex-lightbox">
      <div ref={backdropRef} className="codex-lightbox-backdrop" />
      <img ref={imageRef} src={src} alt={alt} className="codex-lightbox-img" draggable={false} />
    </div>
  );
}
