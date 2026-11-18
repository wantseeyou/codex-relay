// 使用系统事件循环刷新退出状态，按真实 bundle 路径识别客户端。
function run(args) {
  ObjC.import("AppKit");
  const action = args[0];
  const paths = args.slice(1);
  const canonical = path => ObjC.unwrap($(path).stringByResolvingSymlinksInPath);
  const running = path => $.NSWorkspace.sharedWorkspace.runningApplications.js.filter(app =>
    app.bundleURL && canonical(ObjC.unwrap(app.bundleURL.path)) === canonical(path));
  if (action === "discover") return paths.find(path => running(path).length) || paths[0];
  const path = paths[0];
  if (action === "stop") {
    const apps = running(path);
    if (apps.length === 0) return "not_running";
    apps.forEach(app => { if (!app.terminate) throw Error("Client refused to quit"); });
  }
  const deadline = Date.now() + 20000;
  while (true) {
    $.NSRunLoop.currentRunLoop.runUntilDate($.NSDate.dateWithTimeIntervalSinceNow(0.1));
    const active = running(path).filter(app => !app.terminated);
    if (action === "stop" ? active.length === 0 : active.length > 0) return "ok";
    if (Date.now() >= deadline) throw Error("Client state timed out");
  }
}
