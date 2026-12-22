/**
 * Splits a byte stream into lines, without their `\n` or `\r\n`. Chunk
 * boundaries fall anywhere, including inside a multi-byte character. A last
 * line with no newline is still a line; an empty one is not.
 *
 * Ending the loop early cancels the stream, which closes the connection.
 */
export async function* readLines(
  body: ReadableStream<Uint8Array>,
): AsyncGenerator<string, void, void> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let rest = '';
  try {
    for (;;) {
      const { done, value } = await reader.read();
      rest += done ? decoder.decode() : decoder.decode(value, { stream: true });
      const lines = rest.split('\n');
      rest = lines.pop() ?? '';
      for (const line of lines) yield line.replace(/\r$/, '');
      if (done) break;
    }
    if (rest !== '') yield rest;
  } finally {
    // A no-op once the stream has ended. Not awaited: nothing depends on it,
    // and it rejects if the stream already failed.
    reader.cancel().catch(() => {});
  }
}
