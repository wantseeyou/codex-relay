// 向指定 bundle 的运行实例发送正常退出请求，并等待实际退出。
function run(args) {
  ObjC.import('AppKit');
  const targets = $.NSWorkspace.sharedWorkspace.runningApplications.js.filter(app =>
    app.bundleURL && ObjC.unwrap(app.bundleURL.path) === args[0]);
  targets.forEach(app => app.terminate);
  const deadline = Date.now() + 20000;
  while (targets.some(app => !app.terminated)) {
    if (Date.now() >= deadline) throw new Error('Client is still running');
    $.NSThread.sleepForTimeInterval(0.2);
  }
  return 'exited';
}
