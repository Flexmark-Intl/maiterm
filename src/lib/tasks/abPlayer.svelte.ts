/**
 * PORTED FROM THE PHONE (maiLink's `src/lib/ab-player.svelte.ts`, its browser engine), so the
 * desktop compare view (components/tasks/CompareView.svelte) switches takes exactly as the phone
 * does. Keep the two in step: the timing rules below were found on real devices. The phone plays
 * through a native engine on iOS only because Web Audio inside iOS's WKWebView is silent to
 * AirPlay; on the Mac the webview's sound goes through the system output.
 *
 * Desktop difference: each take's <audio> is fetched with CORS (`crossOrigin`), because the files
 * come from the `decision://` scheme, another origin than the page, and Web Audio plays a
 * cross-origin element without CORS as silence (mailink/decision_serve.rs sends the header).
 *
 * One timeline over several audio takes, switching which one you hear in an instant (protocol 0.37
 * decision options). Every take plays at once in its own <audio>, routed through a gain node, and a
 * switch only fades gains over a few milliseconds: no seek, no gap, no click, at any file length.
 * Decoding the takes into memory would be sample-exact, but six ten-minute mixes decode to over a
 * gigabyte, and media elements in step are near enough to hear the difference between takes.
 *
 * The shared moment: an option's `startAt` is where the common point falls in its own file, so take
 * `i` plays at `s + offset[i]` for one shared position `s`. `s` starts where the take with the
 * LARGEST offset is at 0 (so every take's lead-in can be heard), and runs until the last take ends;
 * a take outside its own range (not yet started, or ended) is silent.
 *
 * Video takes: the sound still comes from an <audio> per take, and the picture from a MUTED
 * <video> per take that follows it ({@link AbPlayer.videos}, stacked by the view with the heard one
 * on top). iOS WebKit lets only ONE video with sound play at a time and pauses the rest as each
 * starts (seen on the simulator, 2026-12-12), while audio elements and muted videos all play
 * together; four 1080p muted videos plus four audio elements kept playing on an iPhone 17 Pro Max.
 */
/** How early a take is started ahead of its start, to cover the element's own start-up delay. */
const LEAD = 0.03;

export class AbPlayer {
	playing = $state(false);
	/** Play was tapped and the takes are being unlocked; nothing is heard yet */
	starting = $state(false);
	/** the shared position, seconds (see the class comment) */
	pos = $state(0);
	active = $state(0);
	/** the take whose picture is shown: always the heard one here (no output latency to wait out) */
	get shown(): number {
		return this.active;
	}
	/** each take's duration once its metadata has loaded; NaN until then */
	durations = $state<number[]>([]);
	/** takes that couldn't be loaded */
	failed = $state<boolean[]>([]);
	#attached = $state<boolean[]>([]);

	readonly offsets: number[];
	/** video takes: each take's picture, a muted <video> following its own sound; for the view to mount */
	videos = $state.raw<(HTMLVideoElement | undefined)[]>([]);
	readonly #video: boolean;
	#els: HTMLAudioElement[] = [];
	#gains: GainNode[] = [];
	#ctx: AudioContext | null = null;
	/** takes that have played once inside a tap, so iOS lets them start on their own later */
	#unlocked: boolean[] = [];
	/** bumped by each play and pause, so a play still unlocking knows it was overtaken */
	#run = 0;
	#raf = 0;
	#lastFix = 0;
	/** our own clock while the heard take is silent (before its start or past its end) */
	#clockAt = 0;
	#clockPos = 0;

	constructor(offsets: number[], { video = false }: { video?: boolean } = {}) {
		this.#video = video;
		this.offsets = offsets.map((o) => (Number.isFinite(o) && o > 0 ? o : 0));
		this.durations = offsets.map(() => NaN);
		this.failed = offsets.map(() => false);
		this.#attached = offsets.map(() => false);
		this.pos = this.start;
	}

	/** the earliest shared position: where the take with the longest lead-in is at 0 */
	get start(): number {
		return -Math.max(...this.offsets);
	}
	/** the last shared position any take still has sound at */
	get end(): number {
		const ends = this.durations.map((d, i) => d - this.offsets[i]).filter(Number.isFinite);
		return ends.length ? Math.max(...ends) : this.start;
	}
	/** every take's length is known (or it failed): only then is `end` the real end */
	get known(): boolean {
		return this.durations.every((d, i) => this.failed[i] || Number.isFinite(d));
	}

	/** where the heard take is in its own file */
	get activeTime(): number {
		const t = Math.max(0, this.pos + this.offsets[this.active]);
		const d = this.durations[this.active];
		return Number.isFinite(d) ? Math.min(t, d) : t;
	}
	/**
	 * Every take has its file attached (or failed). Not "every duration known": WebKit may not read a
	 * detached element's metadata until it plays, so waiting for it could keep Play off for good.
	 * Play starts every take in the tap, which is what iOS needs; lengths fill in as they load.
	 */
	get ready(): boolean {
		return this.offsets.every((_, i) => this.failed[i] || this.#attached[i]);
	}

	/** Start on take `i` (before anything plays). */
	startOn(i: number) {
		if (i >= 0 && i < this.offsets.length) this.active = i;
	}

	/** Attach a take's source as it arrives. A null url marks it failed. */
	setSource(i: number, url: string | null, _nativeUri?: string) {
		if (this.#els[i]) return;
		if (!url) {
			this.failed = this.failed.map((f, j) => (j === i ? true : f));
			return;
		}
		const el = new Audio();
		el.crossOrigin = 'anonymous'; // before src: see the header
		el.preload = 'auto';
		el.src = url;
		// `durationchange` as well: WebKit refines an estimate (a VBR mp3) after the metadata, and a
		// wrong length would cut a take's tail or let an ended one restart from 0.
		const length = () => {
			this.durations = this.durations.map((d, j) => (j === i ? el.duration : d));
		};
		el.addEventListener('loadedmetadata', length);
		el.addEventListener('durationchange', length);
		el.addEventListener('error', () => {
			this.failed = this.failed.map((f, j) => (j === i ? true : f));
		});
		this.#els[i] = el;
		if (this.#video) this.#addPicture(i, url);
		this.#attached = this.#attached.map((a, j) => (j === i ? true : a));
		el.load();
		if (this.#ctx) this.#connect(i);
	}

	/** The take's picture. Muted, so iOS lets it play beside the others; it never makes a sound. */
	#addPicture(i: number, url: string) {
		const v = document.createElement('video');
		v.muted = true;
		v.defaultMuted = true;
		v.playsInline = true;
		v.setAttribute('playsinline', '');
		v.disablePictureInPicture = true;
		v.preload = 'auto';
		v.src = url;
		const list = [...this.videos];
		list[i] = v;
		this.videos = list;
	}

	/**
	 * Keep each picture on its own take's sound. A paused take shows the frame at the position (its
	 * first frame before its lead-in is over, its last after it ends); a playing one runs beside its
	 * sound, pulled back into step by a slightly faster or slower rate, because a seek on the picture
	 * you are watching is a visible jump. Only when it is far off (or hidden, or `exact`) is it seeked.
	 */
	#follow(exact: boolean) {
		this.videos.forEach((v, i) => {
			const a = this.#els[i];
			if (!v || !a) return;
			if (a.paused) {
				if (!v.paused) v.pause();
				v.playbackRate = 1;
				const d = this.durations[i];
				const at = this.pos + this.offsets[i];
				const t = Math.max(0, Number.isFinite(d) ? Math.min(at, d - 0.05) : at);
				if (Math.abs(v.currentTime - t) > 0.04) v.currentTime = t;
				return;
			}
			if (v.paused) {
				v.currentTime = a.currentTime;
				v.play().catch(() => {});
				return;
			}
			if (v.seeking) return;
			const behind = a.currentTime - v.currentTime;
			const far = i === this.active && !exact ? 0.5 : 0.1;
			if (Math.abs(behind) > far) {
				v.currentTime = a.currentTime;
				v.playbackRate = 1;
			} else v.playbackRate = Math.abs(behind) < 0.03 ? 1 : behind > 0 ? 1.1 : 0.9;
		});
	}

	#connect(i: number) {
		const ctx = this.#ctx!;
		const g = ctx.createGain();
		g.gain.value = i === this.active ? 1 : 0;
		ctx.createMediaElementSource(this.#els[i]).connect(g).connect(ctx.destination);
		this.#gains[i] = g;
	}

	/** Lazily, inside the first Play tap: iOS only starts an AudioContext from a user gesture. */
	#graph(): AudioContext {
		if (this.#ctx) return this.#ctx;
		const ctx = new AudioContext();
		this.#ctx = ctx;
		this.#els.forEach((el, i) => el && this.#connect(i));
		return ctx;
	}

	/**
	 * Play. First, inside the tap, every take not yet unlocked is started muted and paused again:
	 * iOS lets a media element start only in a tap, and a take that starts later (after its lead-in)
	 * must be able to start on its own. NOTHING is heard and no clock runs until every one has settled
	 * (a refused unlock is retried by the next Play; that take stays silent until then):
	 * a clock running while takes are still unlocking (they can take seconds to buffer) is what
	 * left a take silent at its own downbeat. Then every due take starts together, from the
	 * position, and the heard take becomes the clock.
	 */
	async play() {
		if (this.playing || this.starting) return;
		const run = ++this.#run;
		// Up to the first await runs inside the tap; an await first can lose it.
		const ctx = this.#graph();
		if (this.known && this.pos >= this.end - 0.05) this.pos = this.start;
		const unlocking = this.#els.map((el, i) => {
			if (!el || this.#unlocked[i]) return undefined;
			el.muted = true;
			return el
				.play()
				.then(() => {
					el.pause();
					this.#unlocked[i] = true;
				})
				.catch(() => {})
				.finally(() => (el.muted = false));
		});
		const resumed = ctx.resume().catch(() => {});
		this.starting = true;
		await Promise.all([resumed, ...unlocking]);
		if (run !== this.#run) return; // paused (or played again) meanwhile
		this.starting = false;
		this.playing = true;
		this.#clockAt = ctx.currentTime;
		this.#clockPos = this.pos;
		this.#sync('hard');
		const tick = () => {
			if (!this.playing) return;
			this.#tick();
			this.#raf = requestAnimationFrame(tick);
		};
		this.#raf = requestAnimationFrame(tick);
	}

	pause() {
		this.#run++;
		this.starting = false;
		this.playing = false;
		cancelAnimationFrame(this.#raf);
		for (const el of this.#els) el?.pause();
		this.#follow(true);
	}

	toggle() {
		if (this.playing || this.starting) this.pause();
		else void this.play();
	}

	seek(pos: number) {
		this.pos = Math.max(this.start, this.known ? Math.min(this.end, pos) : pos);
		// Mid-start: only the position. Syncing now would pause takes still being unlocked, and Play
		// places everything from this position when they're done.
		if (this.starting) return;
		if (this.#ctx) {
			this.#clockAt = this.#ctx.currentTime;
			this.#clockPos = this.pos;
		}
		this.#sync('hard');
	}

	/** Hear take `i` from the same moment. */
	switchTo(i: number) {
		if (i === this.active || i < 0 || i >= this.offsets.length) return;
		const prev = this.active;
		this.active = i;
		const ctx = this.#ctx;
		if (!ctx) return;
		const now = ctx.currentTime;
		// ~5 ms fades: fast enough to feel instant, slow enough not to click.
		this.#gains[prev]?.gain.setTargetAtTime(0, now, 0.005);
		this.#gains[i]?.gain.setTargetAtTime(1, now, 0.005);
		if (!this.playing) return;
		// The moment is what you were just hearing, read from that take now; `pos` is up to a frame
		// old. Then move the new take only if it is audibly off: a seek is itself a dropout and a
		// repeat, exactly at the A/B, so in-step takes (silent ones are kept within 60 ms) are left be.
		const el = this.#els[prev];
		const t = el ? el.currentTime : NaN;
		if (el && !el.paused && !el.seeking && t > 0 && t < this.durations[prev]) {
			this.pos = t - this.offsets[prev];
			this.#clockAt = now;
			this.#clockPos = this.pos;
		}
		this.#sync('switch');
	}

	#tick() {
		const ctx = this.#ctx!;
		const el = this.#els[this.active];
		const t = this.pos + this.offsets[this.active];
		const inRange = !!el && Number.isFinite(this.durations[this.active]) && t >= 0 && t < this.durations[this.active];
		if (inRange && !el.paused && !el.seeking) {
			// The heard take is the clock: what you hear and the bar never disagree.
			this.pos = el.currentTime - this.offsets[this.active];
			this.#clockAt = ctx.currentTime;
			this.#clockPos = this.pos;
		} else {
			this.pos = this.#clockPos + (ctx.currentTime - this.#clockAt);
		}
		if (this.known && this.pos >= this.end) {
			this.pause();
			this.pos = this.end;
			return;
		}
		// A take whose start is due comes in on THIS frame, from its own start. Waiting for the drift
		// check would bring it in up to a quarter-second late, just past the moment being compared.
		this.#els.forEach((e, i) => {
			if (!e || !e.paused || this.failed[i]) return;
			const t = this.pos + this.offsets[i];
			if (t >= -LEAD && t < 0.25) {
				e.currentTime = Math.max(0, t);
				e.play().catch(() => {});
			}
		});
		// Correct the others a few times a second, not every frame: a seek is itself a stall.
		if (ctx.currentTime - this.#lastFix > 0.25) this.#sync('soft');
		else this.#follow(false);
	}

	/**
	 * Put every take where the shared position says. THE RULE: `pos` must be fresh when this runs
	 * with the heard take in play (`hard` on play and seek, where `pos` was just set; `switch`, where
	 * it was just read from the take being heard). A stale `pos` here seeks what you hear backwards.
	 * The silent ones are nudged when they drift past
	 * 60 ms. The heard one is the clock: `soft` leaves it alone, `switch` moves it only if it is as
	 * far off as a silent one may be, and `hard` (play, seek) puts it exactly on the position.
	 */
	#sync(mode: 'hard' | 'soft' | 'switch') {
		if (this.#ctx) this.#lastFix = this.#ctx.currentTime;
		this.#els.forEach((el, i) => {
			if (!el) return;
			const raw = this.pos + this.offsets[i];
			const d = this.durations[i];
			// From LEAD before its start: a take started a moment early (above) is not paused again.
			const inRange = raw >= -LEAD && (!Number.isFinite(d) || raw < d);
			if (!inRange) {
				el.pause();
				return;
			}
			const t = Math.max(0, raw);
			const heard = i === this.active;
			const off = Math.abs(el.currentTime - t);
			// A paused take can always be put exactly in place: nothing is heard from it yet.
			const exact = mode === 'hard' || el.paused;
			if (!heard ? off > (el.paused ? 0.01 : 0.06) : exact ? off > 0.01 : mode === 'switch' && off > 0.06)
				el.currentTime = t;
			if (this.playing && el.paused) el.play().catch(() => {});
			if (!this.playing && !el.paused) el.pause();
		});
		// A switch reveals a picture that was hidden: put it in place now, not half a second off.
		this.#follow(mode !== 'soft');
	}

	destroy() {
		this.pause();
		for (const el of this.#els) {
			if (!el) continue;
			el.removeAttribute('src');
			el.load();
		}
		for (const v of this.videos) {
			if (!v) continue;
			v.removeAttribute('src');
			v.load();
		}
		this.videos = [];
		this.#els = [];
		void this.#ctx?.close().catch(() => {});
		this.#ctx = null;
	}
}
