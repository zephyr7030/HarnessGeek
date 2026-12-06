package com.harnessgeek.helper;

import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.IBinder;
import android.os.ServiceManager;
import java.net.InetAddress;
import java.util.Map;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** Observes Android's default network from the root framework helper. */
final class NetworkFramework {
    private static final Map<Integer, String> TRANSPORTS = Map.of(
        NetworkCapabilities.TRANSPORT_WIFI, "wifi",
        NetworkCapabilities.TRANSPORT_CELLULAR, "cellular",
        NetworkCapabilities.TRANSPORT_ETHERNET, "ethernet",
        NetworkCapabilities.TRANSPORT_BLUETOOTH, "bluetooth",
        NetworkCapabilities.TRANSPORT_USB, "usb"
    );

    private NetworkFramework() {}

    /** `{"dns":[{"server":...}]}` for the active network; an empty list while none is active. */
    static JSONObject dnsServers() throws HelperException, JSONException {
        LinkProperties properties;
        try {
            Class<?> service = Class.forName("android.net.IConnectivityManager");
            properties = (LinkProperties) service.getMethod("getActiveLinkProperties").invoke(connectivity());
        } catch (ReflectiveOperationException | LinkageError error) {
            throw new HelperException("CAPABILITY_UNAVAILABLE");
        }
        JSONArray servers = new JSONArray();
        if (properties != null) {
            for (InetAddress server : properties.getDnsServers()) {
                servers.put(new JSONObject().put("server", server.getHostAddress()));
            }
        }
        return new JSONObject().put("dns", servers);
    }

    static JSONObject defaultNetwork() throws HelperException, JSONException {
        try {
            Class<?> service = Class.forName("android.net.IConnectivityManager");
            Object manager = connectivity();
            Network active = (Network) service.getMethod("getActiveNetwork").invoke(manager);
            if (active == null) return new JSONObject();
            LinkProperties properties = (LinkProperties) service
                .getMethod("getLinkProperties", Network.class).invoke(manager, active);
            NetworkCapabilities capabilities = (NetworkCapabilities) service
                .getMethod("getNetworkCapabilities", Network.class, String.class, String.class)
                .invoke(manager, active, "root", null);
            return new JSONObject()
                .put("interface_name", properties == null ? null : properties.getInterfaceName())
                .put("transport", transport(capabilities));
        } catch (ReflectiveOperationException | LinkageError error) {
            throw new HelperException("CAPABILITY_UNAVAILABLE");
        }
    }

    private static Object connectivity() throws HelperException, ReflectiveOperationException {
        IBinder binder = ServiceManager.getService("connectivity");
        if (binder == null) throw new HelperException("CAPABILITY_UNAVAILABLE");
        return Class.forName("android.net.IConnectivityManager$Stub")
            .getMethod("asInterface", IBinder.class).invoke(null, binder);
    }

    private static String transport(NetworkCapabilities capabilities) {
        if (capabilities == null) return null;
        if (capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) return "vpn";
        String known = null;
        for (Map.Entry<Integer, String> entry : TRANSPORTS.entrySet()) {
            if (capabilities.hasTransport(entry.getKey())) {
                if (known != null) return null;
                known = entry.getValue();
            }
        }
        return known;
    }
}
