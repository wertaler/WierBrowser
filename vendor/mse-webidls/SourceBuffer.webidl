enum AppendMode { "segments", "sequence" };
[Exposed=Window]
interface SourceBuffer : EventTarget {
  [SetterThrows] attribute AppendMode mode;
  readonly attribute boolean updating;
  [GetterThrows] readonly attribute TimeRanges buffered;
  [SetterThrows] attribute double timestampOffset;
  [SetterThrows] attribute double appendWindowStart;
  [SetterThrows] attribute unrestricted double appendWindowEnd;
  attribute EventHandler onupdatestart;
  attribute EventHandler onupdate;
  attribute EventHandler onupdateend;
  attribute EventHandler onerror;
  attribute EventHandler onabort;
  [Throws] undefined appendBuffer(BufferSource data);
  [Throws] undefined abort();
  [Throws] undefined changeType(DOMString type);
  [Throws] undefined remove(double start, unrestricted double end);
};
