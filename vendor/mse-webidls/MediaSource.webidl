enum MediaSourceReadyState { "closed", "open", "ended" };
enum EndOfStreamError { "network", "decode" };
[Exposed=Window]
interface MediaSource : EventTarget {
  [Throws] constructor();
  readonly attribute SourceBufferList sourceBuffers;
  readonly attribute SourceBufferList activeSourceBuffers;
  readonly attribute MediaSourceReadyState readyState;
  [SetterThrows] attribute unrestricted double duration;
  attribute EventHandler onsourceopen;
  attribute EventHandler onsourceended;
  attribute EventHandler onsourceclose;
  [Throws] SourceBuffer addSourceBuffer(DOMString type);
  [Throws] undefined removeSourceBuffer(SourceBuffer sourceBuffer);
  [Throws] undefined endOfStream(optional EndOfStreamError error);
  static boolean isTypeSupported(DOMString type);
};
