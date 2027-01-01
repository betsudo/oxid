// SPDX-License-Identifier: Apache-2.0

(expectedEpoch) => {
  const renderer = window.interpreter;
  const socket = renderer?.edits;
  window.oxidRenderRecoveryEpoch = expectedEpoch;
  if (socket?.readyState !== WebSocket.OPEN) return;

  // An OPEN socket can stop delivering Dioxus edits across Android sleep.
  // Give the foreground render a chance to prove the channel is alive.
  window.setTimeout(() => {
    const renderedEpoch = document.getElementById("oxid-android-render-epoch")?.dataset.epoch;
    if (
      renderedEpoch === expectedEpoch ||
      window.oxidRenderRecoveryEpoch !== expectedEpoch ||
      document.visibilityState !== "visible" ||
      window.interpreter !== renderer ||
      renderer.edits !== socket ||
      socket.readyState !== WebSocket.OPEN ||
      renderer.queuedBytes?.length !== 0
    ) return;

    // Dioxus already reconnects this authenticated loopback socket on close
    // and requeues unacknowledged edits. Let it own both behaviours.
    socket.close();
  }, 1000);
}
