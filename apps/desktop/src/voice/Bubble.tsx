/** Transcription bubble next to the orb. Text is rendered as a React text node, never as HTML. */
export function Bubble({ text }: { text: string }) {
  return (
    <div className="voice-bubble" role="status" aria-live="polite">
      {text}
    </div>
  );
}
