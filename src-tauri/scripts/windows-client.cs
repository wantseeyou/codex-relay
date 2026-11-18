using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text;
using System.Threading.Tasks;
using Microsoft.Win32.SafeHandles;

namespace CodexRelay
{
    public sealed class WindowsClientProcess : IDisposable
    {
        // 持有原进程句柄，停止时不按可能复用的 PID 重新查找。
        private readonly SafeProcessHandle handle;
        // 记录原进程 ID，仅用于窗口归属校验和诊断。
        public readonly int Id;
        // 当前配置器所在的 Windows 会话。
        public static readonly int CurrentSessionId = GetCurrentSession();
        // 注册应用激活调用的最长等待秒数。
        private const int ActivationTimeoutSeconds = 20;

        // 保存已核验的原进程句柄。
        private WindowsClientProcess(int id, IntPtr nativeHandle)
        {
            Id = id;
            handle = new SafeProcessHandle(nativeHandle, true);
        }

        // 读取当前配置器所在会话。
        private static int GetCurrentSession()
        {
            using (Process self = Process.GetCurrentProcess()) { return self.SessionId; }
        }

        // 按映像路径、创建时间、用户和会话核验停止目标。
        public static WindowsClientProcess Capture(int id, string expectedPath, long expectedBirth)
        {
            IntPtr native = OpenProcess(0x00101001, false, id);
            if (native == IntPtr.Zero)
            {
                int error = Marshal.GetLastWin32Error();
                if (error == 87) { return null; }
                throw new Win32Exception(error, "Cannot open client process PID " + id);
            }
            WindowsClientProcess process = new WindowsClientProcess(id, native);
            try
            {
                if (process.HasExited) { process.Dispose(); return null; }
                StringBuilder image = new StringBuilder(32768);
                int length = image.Capacity;
                if (!QueryFullProcessImageName(process.handle, 0, image, ref length))
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot inspect client image PID " + id);
                long birth, exit, kernel, user;
                if (!GetProcessTimes(process.handle, out birth, out exit, out kernel, out user))
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot inspect client creation time PID " + id);
                if (!String.Equals(Path.GetFullPath(image.ToString()), Path.GetFullPath(expectedPath), StringComparison.OrdinalIgnoreCase) || birth != expectedBirth)
                    throw new InvalidOperationException("Client process identity changed PID " + id);
                uint session;
                if (!ProcessIdToSessionId(id, out session))
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot inspect client session PID " + id);
                using (WindowsIdentity current = WindowsIdentity.GetCurrent())
                {
                    if (session != CurrentSessionId || process.Owner() != current.User.Value)
                        throw new InvalidOperationException("Client belongs to another user or Windows session PID " + id);
                }
                return process;
            }
            catch { process.Dispose(); throw; }
        }

        // 从持有的原句柄确认进程是否已经退出。
        public bool HasExited
        {
            get
            {
                uint result = WaitForSingleObject(handle, 0);
                if (result == 0) { return true; }
                if (result == 258) { return false; }
                throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot wait for client PID " + Id);
            }
        }

        // 读取原进程令牌的用户 SID，不依赖进程名称或管理员角色猜测归属。
        private string Owner()
        {
            IntPtr token;
            if (!OpenProcessToken(handle, 8, out token))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot inspect client owner PID " + Id);
            try
            {
                int length;
                GetTokenInformation(token, 1, IntPtr.Zero, 0, out length);
                if (length <= 0) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
                IntPtr buffer = Marshal.AllocHGlobal(length);
                try
                {
                    if (!GetTokenInformation(token, 1, buffer, length, out length))
                        throw new Win32Exception(Marshal.GetLastWin32Error());
                    return new SecurityIdentifier(Marshal.ReadIntPtr(buffer)).Value;
                }
                finally { Marshal.FreeHGlobal(buffer); }
            }
            finally { CloseHandle(token); }
        }

        // 枚举包含隐藏或有属主窗口的顶层窗口，不依赖 MainWindowHandle。
        private static List<IntPtr> Windows(int id, bool visibleOnly)
        {
            List<IntPtr> windows = new List<IntPtr>();
            if (!EnumWindows(delegate(IntPtr window, IntPtr parameter)
            {
                uint owner;
                GetWindowThreadProcessId(window, out owner);
                if (owner == id && (!visibleOnly || IsWindowVisible(window))) { windows.Add(window); }
                return true;
            }, IntPtr.Zero)) { throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot enumerate client windows"); }
            return windows;
        }

        // 通过原生窗口枚举检查界面，不把主窗口句柄缺失当作未启动。
        public static bool HasVisibleWindow(int id) { return Windows(id, true).Count != 0; }

        // 向原进程所属窗口发送正常关闭请求，返回成功投递的数量。
        public int RequestClose()
        {
            int sent = 0;
            foreach (IntPtr window in Windows(Id, false))
            {
                uint owner;
                GetWindowThreadProcessId(window, out owner);
                if (!HasExited && owner == Id && PostMessage(window, 0x0010, IntPtr.Zero, IntPtr.Zero)) { sent++; }
            }
            return sent;
        }

        // 仅结束仍存活的原进程，避免 taskkill 按名称或新 PID 扩大范围。
        public void Terminate()
        {
            if (HasExited) { return; }
            if (!TerminateProcess(handle, 0))
            {
                int error = Marshal.GetLastWin32Error();
                if (!HasExited) { throw new Win32Exception(error, "Cannot terminate client PID " + Id); }
            }
        }

        // 释放进程句柄。
        public void Dispose() { handle.Dispose(); }

        // 检查配置器是否以管理员令牌运行。
        public static bool IsElevated()
        {
            using (WindowsIdentity current = WindowsIdentity.GetCurrent())
                return new WindowsPrincipal(current).IsInRole(WindowsBuiltInRole.Administrator);
        }

        // 为注册应用激活设置上限，避免 Windows COM 服务挂起时占用操作锁。
        public static uint Activate(string appId)
        {
            Task<uint> activation = Task.Run(delegate { return ActivateApplication(appId); });
            if (!activation.Wait(TimeSpan.FromSeconds(ActivationTimeoutSeconds)))
                throw new TimeoutException("MSIX activation timed out after " + ActivationTimeoutSeconds + " seconds; check whether Codex is suspended");
            return activation.Result;
        }

        // 按已注册 AUMID 激活 MSIX，保留客户端所需的包上下文。
        private static uint ActivateApplication(string appId)
        {
            object manager = new ApplicationActivationManager();
            try
            {
                uint id;
                int result = ((IApplicationActivationManager)manager).ActivateApplication(appId, IsElevated() ? "--do-not-de-elevate" : "", 0, out id);
                Marshal.ThrowExceptionForHR(result);
                return id;
            }
            finally { Marshal.FinalReleaseComObject(manager); }
        }

        // 声明 Windows 原生窗口枚举回调。
        private delegate bool EnumWindow(IntPtr window, IntPtr parameter);
        [ComImport, Guid("45BA127D-10A8-46EA-8AB7-56EA9078943C")]
        private class ApplicationActivationManager { }
        [ComImport, Guid("2E941141-7F97-4756-BA1D-9DECDE894A3D"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IApplicationActivationManager
        {
            // 请求 Windows Shell 激活指定注册应用。
            [PreserveSig]
            int ActivateApplication([MarshalAs(UnmanagedType.LPWStr)] string appId, [MarshalAs(UnmanagedType.LPWStr)] string arguments, uint options, out uint processId);
        }

        // 以最小权限打开待核验进程。
        [DllImport("kernel32.dll", SetLastError = true)] private static extern IntPtr OpenProcess(uint access, bool inherit, int id);
        // 从原句柄读取真实映像路径。
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] private static extern bool QueryFullProcessImageName(SafeProcessHandle process, uint flags, StringBuilder path, ref int length);
        // 从原句柄读取创建时间，识别 PID 复用。
        [DllImport("kernel32.dll", SetLastError = true)] private static extern bool GetProcessTimes(SafeProcessHandle process, out long birth, out long exit, out long kernel, out long user);
        // 读取进程所在的 Windows 会话。
        [DllImport("kernel32.dll", SetLastError = true)] private static extern bool ProcessIdToSessionId(int id, out uint session);
        // 查询原句柄是否已经退出。
        [DllImport("kernel32.dll", SetLastError = true)] private static extern uint WaitForSingleObject(SafeProcessHandle process, uint milliseconds);
        // 仅结束原句柄指向的已核验进程。
        [DllImport("kernel32.dll", SetLastError = true)] private static extern bool TerminateProcess(SafeProcessHandle process, uint exitCode);
        // 释放原生令牌句柄。
        [DllImport("kernel32.dll", SetLastError = true)] private static extern bool CloseHandle(IntPtr handle);
        // 打开原进程令牌以核验用户归属。
        [DllImport("advapi32.dll", SetLastError = true)] private static extern bool OpenProcessToken(SafeProcessHandle process, uint access, out IntPtr token);
        // 读取令牌中的用户 SID。
        [DllImport("advapi32.dll", SetLastError = true)] private static extern bool GetTokenInformation(IntPtr token, int type, IntPtr buffer, int length, out int required);
        // 枚举当前 Windows 会话的顶层窗口。
        [DllImport("user32.dll", SetLastError = true)] private static extern bool EnumWindows(EnumWindow callback, IntPtr parameter);
        // 校验窗口所属的进程 ID。
        [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr window, out uint id);
        // 判断窗口是否可见。
        [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr window);
        // 向核验过归属的窗口投递关闭消息。
        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)] private static extern bool PostMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
    }
}
