// French phrases Ifa speaks for an incoming call. Templates over a name Ifa checked (`sanitizeSender`);
// the banner's text is never read as is.

/** « Awa vous appelle. »; « Un appel. » when the caller is not readable or not name-shaped. */
export const CALL_SPOKEN_FR = (caller: string | null) => (caller ? `${caller} vous appelle.` : 'Un appel.');
