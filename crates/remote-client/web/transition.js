//! Moves the draft composer from its resting position to the first turn without moving keyboard focus.
import {
  DRAFT_HERO_TRANSITION_ANIMATION_ID as ANIMATION_ID,
  DRAFT_HERO_TRANSITION_EASING as EASING,
  runMobileComposerTransition,
} from "./draft-hero.js";

const durationMs = 320;

export function dockComposer(chat, update) {
  if (!chat.classList.contains("draft")) return update();
  return runMobileComposerTransition(update, { active: !document.hidden, durationMs });
}

export function draftTransition(chat, composer, draft, sending) {
  if (draft === chat.classList.contains("draft")) return;
  const mobile = chat.ownerDocument?.documentElement.dataset.mobileComposerRouteTransition;
  const animate = !draft && sending && !mobile && composer.animate && !matchMedia("(prefers-reduced-motion: reduce)").matches;
  const before = animate ? composer.getBoundingClientRect().top : null;
  chat.classList.toggle("draft", draft);
  if (!animate) return;
  return () => {
    const offset = before - composer.getBoundingClientRect().top;
    if (Math.abs(offset) < 1) return;
    composer.animate(
      [{ transform: "translateY(" + offset + "px)" }, { transform: "translateY(0)" }],
      { id: ANIMATION_ID, duration: durationMs, easing: EASING },
    );
  };
}
